# Changing a server's software, safely

A **change** is one piece of work that can break a server: another version, other software, an update of mods or plugins,
or a modpack. It takes a backup, does the work, starts the server and offers to undo it. Sign-in and errors are in
[`auth.md`](auth.md), jobs in [`servers.md`](servers.md), mods and packs in [`content.md`](content.md).

## Software

Under `/api/v1/servers/{id}`. Only for servers with the capability `minecraft-java`, else `409 conflict`.

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /software` | `startup.read` | `200` `Software` | |
| `GET /software/{kind}/versions` | `startup.read` | `200` `{versions, loaders}` | `503 unavailable` |
| `POST /software` | `server.reinstall` | `202` `Change`; body `{kind, version, loader?, accept_eula, start}` | `409 conflict`, `422`, `503` |

- `kind` is `paper`, `purpur`, `fabric`, `quilt`, `forge`, `neoforge` or `vanilla`. Each is a template that comes with the
  panel, `minecraft-<kind>`, with the variables `MINECRAFT_VERSION`, `LOADER_VERSION` (not for Paper, Purpur and Vanilla)
  and `EULA`. Its install script downloads the software, checks its hash where one is published, and replaces nothing
  but the software. Worlds, mods and settings stay.
- `Software` has `kind`, `version` and `loader` as the settings have them, with null for what cannot be told, as on an
  imported egg, and `kinds`, those that can be chosen.
- `versions` are releases, newest first, each `{version, java}`. `loaders` are for the newest version, or for
  `?version=`, newest first, with `stable`. Both are cached for 10 minutes.
- Changing moves the server to the newest version of that template, and sets the Java image: the lowest one the
  template lists that is at least what Mojang names for the version. Values the new template has too are kept. A startup command of the server's
  own is dropped, because it belongs to the old software; `Change.notes` says so.
- `accept_eula` must be true unless the server has accepted it already: `422` on `accept_eula`.
- A lower Minecraft version than now is allowed, and `notes` warns that worlds may not load.

## Changes

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /servers/{id}/changes` | `startup.read` | `200`, the latest 10 `Change` | |
| `POST /servers/{id}/changes/{change}/rollback` | `server.reinstall` | `202` `Change` | `409 conflict`, `503` |
| `POST /servers/{id}/changes/{change}/cancel` | `server.reinstall` | `204` | `409 conflict` once files are being changed |

A `Change` has `id`, `kind` (`software`, `update`, `modpack` or `wipe`, see [`rust.md`](rust.md#wipes)), `title` (such as "Paper 26.4.1"), `status`, `progress`,
`error`, `notes`, `can_roll_back`, `created_by`, `created_at` and `finished_at`. It is sent over the console socket as
`{type: "change", change}` whenever it moves on, and once on connect if there was one in the last day. What it does is
also written in the server's console, as lines of the source `daemon`.

**Status.** `preparing`, `waiting_for_files` (packs only), `stopping`, `backing_up`, `installing`, `starting`, then
`succeeded` or `failed`. After a rollback: `rolling_back`, then `rolled_back` or `failed`.

1. *Preparing* finds out everything that will be downloaded. Nothing has been touched until it ends.
2. *Stopping* stops the server as its owner would, and kills it only after the template's time.
3. *Backing up* makes a backup on the node's own disk, named "Before <title>". It does not count towards the limit of
   backups, and only the latest one of each server is kept. An admin can turn this off in Integrations, and there is
   then nothing to roll back to. If it fails, or is not complete, so does the change, and nothing has been touched.
4. *Installing* stores the new settings and runs the reinstall, puts the files in place, or both.
5. *Starting* is done if the server was on, or `start` is true. The change has `succeeded` when the server is `running`, and
   `failed` when it crashes, stops, or takes longer than 10 minutes. The server is then left as it is, so that its console can be read.

- One change at a time. While one is open nobody can start, stop, reinstall, restore, move, back up or delete the server,
  or change its files or startup settings: `409 conflict`. Kill works, and fails the change. So does a delete by an
  admin.
- **Rolling back** needs the backup and is possible for the latest change, whether it failed or not, until the next one or
  for 7 days. It stops the server, restores the backup, and puts back the template version, image, startup command and
  variables as they were, all of them or, if the restore fails, none. The server is started if it was on before the change.
- A restart of the panel fails a change that is past `waiting_for_files`, with that as its reason. It can be rolled back,
  or asked for again, which is always safe: everything is downloaded anew and replaces what was half done.
  A server that was on is still wanted on after a restart while it was being stopped, backed up or started.
- A failed change before *installing* leaves the server off or on as it was, with everything as it was.

## Recorded

In area `settings`, target the server: `software.change` (`details.kind`, `details.version`), `change.rollback`
(`details.title`) and `change.cancel`. That a change failed is recorded by the system as `change.failed`.
