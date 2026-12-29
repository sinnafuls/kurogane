# Databases contract

MySQL and MariaDB databases for servers, on hosts that an admin registers. Sign-in, origin checks and the error
format are in [`auth.md`](auth.md); the naming of fields is in [`servers.md`](servers.md). Importing and
exporting SQL is not part of this yet.

## Endpoints

Under `/api/v1/servers/{id}`. Each can also answer `401`, `403` and `404`.

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /databases` | `databases.read` | `200` `{items, limit, hosts}` | |
| `POST /databases` | `databases.write` | `201` `Database`; body `{host_id?, name, note, connect_from}` | `409 name_taken`, `409 database_limit`, `409 conflict` without a host or with 20 still being deleted, `422`, `503 unavailable` |
| `DELETE /databases/{database}` | `databases.write` | `204`; body `{name}` must match | `422` |
| `GET /databases/{database}/password` | `databases.password` | `200` `{password}` | `409 conflict` if it was lost |
| `POST /databases/{database}/password` | `databases.password` | `200` `{password}`, a new one | `503 unavailable` |
| `PATCH /database-settings` | admins | `200` `{limit}`; body `{limit}`, 0 to 100 and 1 by default | `422` |

A `Database` has `id`, `name`, `note`, `username`, `connect_from`, `host` (`{id, name, address, port}`),
`size_bytes`, `status` (`ready` or `creating`) and `created_at`. `size_bytes` is null when the host does not
answer within 3 seconds; the list still comes.

**Names.** `name` is 1 to 32 letters, digits and underscores. The database is called `s<the last 12 hex digits of
the server's ID>_<name>`, and its user `u` and 15 random lower-case letters and digits, so names of two servers
never meet. The password is 32 random letters and digits, stored encrypted and bound to the database's ID.

**Connections.** `connect_from` is `%` for any address, an IPv4 address, or one whose last parts are `%`, such
as `172.18.0.%`. Anything else is a `422`. The user has every right on its own database and none elsewhere,
cannot pass rights on, and has at most 50 connections. `_` and `%` in the database's name are escaped in the
grant, where they would otherwise stand for any character.

**Nothing is left behind.** The panel stores the row before it asks the host for anything, and removes it only
after the host has confirmed that the user and the database are gone. A create that fails half way is undone, and
one that a restart cuts short too. Deleting takes the database off the list at once; if the host cannot be
reached, the panel tries again until it worked. The user goes before the database. Deleting a server deletes its
databases the same way.

## Hosts

Admins only, `404` for others.

| Request | Success | Errors |
| --- | --- | --- |
| `GET`, `POST /admin/database-hosts` | `200` list, `201` `DatabaseHost` | `409 name_taken`, `422` |
| `PATCH`, `DELETE /admin/database-hosts/{id}` | `200`, `204` | `409 name_taken`, `409 host_in_use`, `422` |
| `POST /admin/database-hosts/{id}/test` | `200` `{ok, problem, version}` | |

- The body is `{name, address, port, public_address, public_port, tls, username, password, node_id}`. The
  password is stored encrypted, bound to the host's ID, and never sent back. Changing `address`, `port` or
  `tls` needs it again (`422`).
- `tls` is `off`, `required` (encrypted, the certificate not checked) or `verified`. A MySQL account that signs in
  with `caching_sha2_password` needs one of the last two.
- Making or changing one first signs in and checks that the account can create users and databases and pass
  rights on. If not, it is a `422` that names the field when it can be told, and nothing is stored.
- `node_id` limits a host to servers on that node. Without `host_id` a server gets a host of its own node before
  one for every node, and of those the one with the fewest databases.
- One with databases, also with some still being deleted, cannot be deleted or get another `address` or `port`:
  `409 host_in_use`.
- Names and values never become part of a statement unless they passed the rules above or are quoted by one
  function made for it. What the host answers goes to the panel's log, not to people who are not admins.

## The key

Storage keys and these passwords are encrypted with `secret.key`. The panel does not start when that file is
missing while the database has any of them. `kurogane admin forget-secrets` clears those that can be entered or made
again: storage keys, host passwords and database passwords. It asks for confirmation, and leaves two-factor to
`reset-two-factor`.

## Recorded

In area `data`: `database.create`, `database.delete`, `database.password`, `database.password_view`,
`database.settings`. In category `admin`: `database_host.create`, `database_host.update`, `database_host.delete`.
Passwords are never recorded.

The target is the server, and `details.name` the database's name as it is on the host. `database.settings` has `limit`
in place of a name. For `database_host.*` the target is the host.
