# Migrating from Pterodactyl

Admins only: `404` for others, and `403` for every API key. Sign-in and errors are in [`auth.md`](auth.md). Written for
panel 1.15 and Wings 1.13.

**The source is only read.** The panel sends it `GET` requests and nothing else, and never one that adds to its
activity log (`files/contents`, `files/download`, a backup's `download`). The node reads files over SFTP and sends no
request that writes. Pterodactyl itself notes when the key was last used.

| Request | Success | Errors |
| --- | --- | --- |
| `POST /admin/migrations` | `201` `Migration`; body `{url, api_key, password}` | `422`, `429` past 10 in 15 minutes |
| `GET /admin/migrations`, `GET /admin/migrations/{id}` | `200` list, `Migration` | |
| `DELETE /admin/migrations/{id}` | `204`; forgets the key and password, and the list | `409 conflict` while a server is being copied |
| `POST /admin/migrations/{id}/host-key` | `200` `{fingerprint}`; body `{source_node_id, node_id}` | `409 conflict`, `503 node_offline` |
| `POST /admin/migrations/{id}/servers` | `202` `{servers, links}`; body below | `409 conflict`, `409 port_taken`, `422`, `503 node_offline` |
| `POST /admin/migrations/{id}/servers/{item}/cancel` | `202` | `409 conflict` when it is not under way |

## Connecting

- `url` is the panel's address, `https` or `http`. Redirects are not followed. `api_key` is an account key (`ptlc_`) of an
  administrator, which reads both of Pterodactyl's APIs; `password` is that person's own, which SFTP needs.
- **Neither is stored.** They are in memory only, and gone after a restart, after 24 hours, or with `DELETE`. Then
  `connected` is false and copying needs a new connection. Neither they nor a link is ever logged.
- A `Migration` has `id`, `url`, `created_at`, `connected`, `nodes` (`{id, name, host, sftp_port}`), `available` and
  `servers`. `available` lists what is on the source: `{id, name, node_id, owner_email, template, state, limits,
  ports, problems}`. `problems` are sentences saying why one cannot be copied, such as a suspended server, which
  Wings lets nobody read. It is empty when not connected.
- Answers are limited to 16 MiB each and 30 seconds, and lists to 10,000 entries and 64 MiB. The panel waits when the source answers `429`.
  Everything from it is untrusted: it is checked like the body of a request.

## Copying

The body is `{node_id, fingerprint, servers: [{source_id, limits?, accept_running}], time_zone}`, 1 to 50 servers of one
source node.

- **Host key.** `fingerprint` is the SFTP host key of the source node, `SHA256:` and base64. `host-key` asks the new
  node what it sees, for the admin to compare with the source node's own. The password is sent only to a server
  with that key.
- A server that is not off on the source is a `409 conflict` unless `accept_running` is true: files that change while
  they are read may not fit together. Kurogane never stops it.
- `limits` are needed (`422`) where the source has none (0) or one that Kurogane does not accept.

For each server, what cannot be carried over exactly becomes a sentence in `notes`:

- **Template.** The egg, with what it inherits, goes through the egg importer. A template with the same content is used
  again. The install script is not run.
- **Startup.** Image, command and all variables. A value that breaks the template's rules is replaced by the default.
- **Owner and members.** Matched by email address, without regard to case; others get an account with a password that
  nobody knows. `links` has a link for each to set one, `{username, email, url}`, shown this once; when email is set
  up it is sent instead and `url` is null. Nobody becomes an admin. A username that is taken or not allowed is
  changed. Accounts stay when a copy fails.
- **Permissions** by the table below.
- **Schedules** in `time_zone`, all of them paused, so that nothing happens twice. "Only when online", "continue on
  failure" and a backup's ignored files have no counterpart.
- **Ports** keep their number where it is free, and otherwise get the lowest free one that no other server
  being copied is to keep. Notes are kept.
- **Limits on databases, backups and ports** as they are, 100 at most.
- **Files** with their content, mode, time and empty folders. A name that is not UTF-8 is left out with a note, and so
  is all that is in such a folder. Links are left out, because Wings does not say where
  they lead, and so are files on the egg's denylist, which it hides. The API does not give a denylist that an egg
  inherits, so a server whose egg takes settings or a script from another one gets a note that hidden files may be
  missing.
- What the egg's features ask for (such as accepting a EULA) is read from the server, as the egg itself does not say it.
- **Not copied**: databases, backups, SSH keys, two-factor, API keys and activity.

| Pterodactyl | Kurogane |
| --- | --- |
| `websocket.connect` | `console.read` |
| `control.console` | `console.write` |
| `control.start`, `stop`, `restart` | `power.start`, `power.stop`, `power.restart`; `stop` also gives `power.kill` |
| `file.read`, `read-content` | `files.read` with both, else nothing |
| `file.create`, `update`, `delete`, `archive` | `files.write` with all four, since it covers deleting and archives, else nothing |
| `file.sftp` | `files.sftp` |
| `backup.read`, `create`, `delete`, `download`, `restore` | the same under `backups` |
| `allocation.read`; `create`, `update`, `delete` | `network.read`; `network.write` with all three |
| `startup.read`; `update` and `docker-image` | `startup.read`; `startup.write` with both, since it changes the image too, else nothing |
| `database.read`; `create`, `update`, `delete`; `view_password` | `databases.read`; `databases.write` with `create` and `delete`; `databases.password` with `view_password` and `update`, since it renews passwords too |
| `schedule.read`; `create`, `update`, `delete` | `schedules.read`; `schedules.write` with all three |
| `user.read`, `create`, `update`, `delete` | `members.manage` with all four, else nothing |
| `settings.rename`, `settings.reinstall`, `activity.read` | `server.rename`, `server.reinstall`, `activity.read` |

Names that Kurogane does not have are dropped with a note. A right that needs several is given only with all of them:
nobody may do more than before, but for killing a server they may stop.

An item in `servers` has `id`, `source_id`, `name`, `status` (`waiting`, `copying`, `done`, `failed`, `cancelled`),
`progress`, `server_id`, `error` and `notes`. Two are copied at once. The server is `offline` afterwards, and nothing
starts it. One that fails, is cancelled, or was cut off by a restart of the panel is deleted from Kurogane like any
server, and can be copied again.

## On the node

The panel makes the server without an install, sends `apply`, and then `BackupRequest` with `import`, under the job's
ID (kind `import`). It is answered and reported like a restore, and accepted in the state `created`.

- The daemon connects to the address it is given, which may be private since an admin chose it, checks the host key
  before it sends the password, and keeps the password in memory only.
- It reads the tree into the staging area through its own file layer, so that no name leads outside, with the
  limits of a restore on entries, path length, free disk and the server's disk limit. Then it changes places as in a
  restore. A name with `/`, an empty one, `.` and `..` end the import.
- Every file's size is compared with the listing. Afterwards the whole tree is listed again, and what has another size or
  time is read again, twice at most. What still changes becomes a note.
- 60 seconds of silence, 24 hours in all, a cancel or a daemon that stops ends it, with nothing in place. Notes and the size come back in
  `BackupMade`, without a hash.

## Recorded

In category `admin`, on `settings`: `migration.connect` (`details.host`). `user.migrate` for each account that is made. In
area `settings` of the server: `server.create` with `details.from`, the source's host.
