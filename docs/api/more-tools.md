# Sleep, trash, copies, SQL, bulk actions and the overview

Sign-in and errors are in [`auth.md`](auth.md), jobs in [`servers.md`](servers.md).

## Sleep when empty

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /servers/{id}/sleep` | `network.read` | `200` `{after_minutes, available}` | |
| `PUT /servers/{id}/sleep` | `network.write` | the same; body `{after_minutes}` | `409 conflict`, `422` |

- `after_minutes` is 5 to 1440, or null for never, which is the default. It needs the capability `minecraft-java`, else `409`. A change applies at once.
- The node asks the running server every 30 seconds how many play, as a game's server list does. When nobody has for that long, the server is stopped. A server that gives no answer is taken to be in use.
- **Asleep is not a state.** `Server.state` is `offline` and `Server.asleep` true, also in the `state` message of the console socket. The panel does not start such a server by itself after a reconnect.
- While it sleeps the node answers on its primary port: the server list shows it as asleep, and someone who joins is told that it is starting and to join again in a moment. Asking for the list does not wake it.
- Joining does so only with a valid name, and only for those on the whitelist when that is on, and never for those banned. At most 10 connections a minute from one address are answered.
- A start wakes it too. A stop, kill or suspension makes it plainly offline, and so does turning sleep off; so does a move, a restore or a copy of the server. What needs a server to be off works while it sleeps, and a join during that is told to try later.

## Trash

`POST /files/delete` moves what it deletes into the trash unless its body has `permanent: true`.

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /servers/{id}/trash` | `files.read` | `200` `{items, keep_days}`, newest first, at most 1000 | |
| `POST /servers/{id}/trash/restore` | `files.write` | `204`; body `{ids}` | `404`, `409 file_exists`, `409 conflict` |
| `POST /servers/{id}/trash/empty` | `files.write` | `204`; body `{ids}`, or null for everything | |

- An item has `id`, `path` (where it was), `kind`, `size_bytes`, `deleted_at` and `expires_at`, 7 days later. The node then deletes it.
- The trash is outside the server's directory: not in backups, SFTP or the file manager. It counts towards the disk limit, so a full server needs `permanent` or an emptied trash.
- Restoring makes missing parent directories and never replaces anything: at the first item whose place is taken it stops with `409 file_exists`, and those before it stay restored.
- What is deleted over SFTP, by the game or by a restore is gone at once. Moving a server to another node, a reinstall excepted, empties its trash, and so does deleting it.
- If something cannot be moved into the trash it is not deleted, and the request fails.

## Copies

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `POST /servers/{id}/clone` | admins | `202` `{server, job}`; body `{name, node_id?, owner_id?}` | `409 conflict`, `422`, `503` |
| `POST /servers/{id}/import/check` | `backups.restore` | `200` `{fingerprint}`; body `{host, port}` | `422`, `429`, `503` |
| `POST /servers/{id}/import` | `backups.restore` | `202` `{job}`; body `{host, port, username, password, directory, fingerprint, name}` | `409 conflict`, `422`, `503` |
| `POST /servers/{id}/import/cancel` | `backups.restore` | `202` | `409 conflict` |

- **Clone.** The source has to be off with nothing else being done to it, so that its files are all there. The new server gets its template version, image, command, variables, limits and tags, new ports, and every file, compared by hash. It does not get members, schedules, databases, backups, addresses,
  mounts or SFTP passwords. The archive is made and sent as in a move, and the source is never changed. Job kind `clone`, on the new server; a failed or cancelled one deletes the new server. It is not started, because two servers with the same settings may disturb each other. A source that was asleep is plainly offline afterwards.
- **Import** replaces all of the server's files with those of a directory on another host, read over SFTP by the node. `name` must match the server's. The server has to be off. The host key's fingerprint has to be confirmed first, and the password goes only to a host that has it. The password is never stored or
  logged. Nothing of the server changes until everything has arrived. The host must be at a public address, except for admins, checked on the address connected to. Job kind `import`. `directory` is `/` by default.

## SQL

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /servers/{id}/databases/{database}/export` | `databases.password` | `200`, a `.sql` file | `429`, `503` |
| `POST /servers/{id}/databases/{database}/import` | `databases.password` | `200` `{statements}` | `409 conflict`, `413`, `422`, `503` |

- Both sign in to the database host as that database's own user, never as the panel's administrator, so that a file can do nothing its owner could not do by hand.
- An export is one consistent snapshot: tables with their rows, then views, triggers, routines and events. Binary values are written in hex. It is streamed, and one that fails breaks off and never looks complete; the last line says `-- Complete`.
- An import is the file as the body, at most 256 MiB. Statements are told apart as MySQL's own client does: quotes, comments and `DELIMITER`. It stops at the first that fails: `422` on `body` with its number and the host's message; those before it stay done. `USE`, `CREATE DATABASE` and `LOAD DATA LOCAL` are refused.
- One at a time for each database and 4 in all: `429`. Each may take an hour.
- A MySQL host with its binary log on (the default) lets no database user make functions or triggers, so an import that holds them stops there unless the host has `log_bin_trust_function_creators = 1`.

## Many servers at once

`POST /servers/bulk`, body `{server_ids, action, command?}`, answers `200` with a list of `{server_id, ok, problem}` in the same order.

- `action` is `start`, `stop`, `restart`, `kill` or `command`; `command` follows the rules of the console. 1 to 100 servers, each once.
- `problem` is null when `ok`, and else the problem document that the single action would have answered with.
- Every server is checked and recorded as if it had been asked for alone. One the caller may not see says the same as one that does not exist. 8 at a time.

## Overview

`GET /admin/overview`, admins only, `404` for others: `servers` (`total`, `running`, `offline`, `crashed`, `asleep`, `suspended`, `unknown`), `users`, `nodes` (`total`, `online`), `databases`, `backups` (`count`, `size_bytes`), `ports` (`used`, `total`), and for each node
its `id`, `name`, `state`, servers, ports used and in all, and memory and disk used, promised to servers and in all.

The nodes are listed in `per_node`, by name, each with `memory` and `disk` as `{used, allocated, total}`; `used` is null while the node is not connected and `total` until it first connects. `offline` leaves out the `asleep`, `suspended` counts a server whatever else it is, and `unknown` are those on nodes that are not connected. A port is a number on an address.

## Recorded

In area `settings`: `server.sleep` (`details.after_minutes`), `server.clone` on both servers (`details.from`, `details.to`), `server.import` (`details.host`). In area `files`: `trash.restore`, `trash.empty` (`details.count`, none when everything is emptied), and `files.delete` as before with `details.permanent`. In area `data`: `database.export`, `database.import` (`details.name`).
Bulk actions are recorded as the single ones.
