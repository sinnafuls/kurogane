# Ports, mounts and server settings

Sign-in and errors are in [`auth.md`](auth.md). A suspended server answers `403` to all but admins.

## Ports

A port is one number on one address of the node, for TCP and UDP together. The first is the primary port, which the
template's settings name.

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /servers/{id}/ports` | `network.read` | `200` `{items, limit, available}` | |
| `POST /servers/{id}/ports` | `network.write` | `201` `Port`; body `{note, port?}` | `409 port_limit`, `409 port_taken`, `409 conflict` when the node has none free, `422` |
| `PATCH /servers/{id}/ports/{port}` | `network.write` | `200` `Port`; body `{note?, primary?}` | `409 conflict`, `422` |
| `DELETE /servers/{id}/ports/{port}` | `network.write` | `204` | `409 conflict` for the primary one |
| `PATCH /servers/{id}/network-settings` | admins | `200` `{limit}`; body `{limit}`, 0 to 100 | `422` |

- A `Port` has `id` (of its TCP allocation), `ip`, `port`, `note` and `primary`. `note` is up to 64 characters under
  the rules for names, and may be empty.
- `limit` is how many extra ports people may add by themselves. It is 0 by default, so that only admins add ports.
  Admins may go past it, and may name the `port`; for others that is a `403`. Others get the lowest free one.
- `primary` can only be set to `true`, and the old one becomes an extra port.
- A change takes effect at the next start. `available` says whether the node has a free port.
- Nothing changes while the server is being installed, restored, moved or deleted: `409 conflict`.

## Settings

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `PATCH /servers/{id}` | `server.rename` | `200` `Server`; body `{name}` | `422` |
| `PATCH /admin/servers/{id}` | admins, `404` for others | `200` `Server`; body `{owner_id?, limits?, tags?}` | `409 conflict`, `422` |
| `POST /admin/servers/{id}/suspend`, `.../unsuspend` | the same | `204`, also when it already is | |

- `limits` holds any of `memory_bytes`, `cpu_percent` and `disk_bytes`, within the rules for creating a server, and
  takes effect at the next start. The node watches a new disk limit at once.
- A new owner must exist (`422` on `owner_id`). They are taken off the members, and the old owner keeps no access. The
  server's backup storage goes back to the node's own disk if it belonged to the old owner. `409 conflict` while
  a backup to that storage is running.
- `tags` is up to 10 labels of 1 to 24 characters under the rules for names, without two that differ only in case.
  `Server` gains `tags`, and `GET /servers?tag=` finds servers by one, without regard to case.
- Suspending stops the server and closes consoles and SFTP sessions within 5 seconds. Schedules do not run
  meanwhile. Lifting it starts nothing.

## Mounts

A mount shows a directory of the node inside a server's container. Admins only, `404` for others.

| Request | Success | Errors |
| --- | --- | --- |
| `GET`, `POST /admin/mounts` | `200` list, `201` `Mount`; body `{name, source, target, read_only, node_ids}` | `409 name_taken`, `422` |
| `PATCH`, `DELETE /admin/mounts/{id}` | `200`, `204` | `409 name_taken`, `409 mount_in_use`, `422` |
| `GET`, `PUT /admin/servers/{id}/mounts` | `200` list of `Mount`; body `{mount_ids}`, up to 10 | `422` |

- **The node decides what may be mounted.** `AKAGANE_MOUNTS` lists the directories, and none is by default. `source`
  must be one of them exactly, not a directory inside one: a server that can write to a shared directory could
  otherwise put a link in the way. `GET /admin/nodes` shows the list each node reported as `mounts`.
- Every node in `node_ids` must have reported `source`, or the answer is `422` on `node_ids`; so a node that has
  never connected cannot be named. A change checks the nodes it adds, and all of them when `source` changes.
- `read_only` is `true` unless given. One that servers can write to is shared by all that have it.
- `target` is an absolute path without `.`, `..` or empty parts, of at most 255 characters. It is not `/`, and
  neither in, nor above, `/home/container`, `/mnt/server`, `/tmp`, `/proc`, `/sys`, `/dev`, `/etc`, `/run`, `/usr`,
  `/bin`, `/sbin` or `/lib`. No two mounts of a server may be the same or inside one another.
- Installs get no mounts. What is in one is not in backups, the file manager, SFTP or the disk limit, and does not
  move with the server.
- A mount in use on a server cannot be deleted, or taken off that server's node. A server with a mount that the new
  node does not have cannot be moved there: `422` on `node_id`.

## Recorded

In area `settings`: `network.add`, `network.update`, `network.remove` (`details.port`), `network.settings`
(`details.limit`), `server.rename` (`details.from`), `server.settings` (`details.limits`, `details.owner`,
`details.tags`, only what changed), `server.suspend`, `server.unsuspend`, `server.mounts` (`details.mounts`, names).
In category `admin`, with target kind `mount`: `mount.create`, `mount.update`, `mount.delete`. A change that changes
nothing is not recorded.
