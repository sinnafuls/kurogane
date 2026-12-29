# Backups contract

Backups of a server's files, and the storage they go to. Sign-in, origin checks and the error format are in
[`auth.md`](auth.md); jobs, pages and the naming of fields are in [`servers.md`](servers.md). What the panel
and the node say to each other is in [`nodes.md`](../nodes.md).

## Endpoints

Under `/api/v1/servers/{id}`. Each can also answer `401`, `403` and `404`.

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /backups` | `backups.read` | `200`, page of `Backup`, newest first | |
| `POST /backups` | `backups.create` | `202` `{backup, job}`; body `{name}` | `409 conflict`, `409 backup_limit`, `409 idempotency_mismatch`, `422`, `503 node_offline` |
| `PATCH /backups/{backup}` | `backups.delete` | `200` `Backup`; body `{name?, locked?}` | `409 conflict`, `422` |
| `DELETE /backups/{backup}` | `backups.delete` | `204` | `409 conflict` while locked, or while it is being restored |
| `POST /backups/{backup}/cancel` | `backups.create` | `204` | `409 conflict` if it is not running |
| `POST /backups/{backup}/restore` | `backups.restore` | `202` `{job}`; body `{name}`, the server's name | `409 conflict`, `422`, `503 node_offline` |
| `GET /backups/{backup}/content` | `backups.download` | `200`, the archive | `409 conflict` if not complete, `429`, `503` |
| `GET /backup-settings` | `backups.read` | `200` `BackupSettings` | |
| `PATCH /backup-settings` | `backups.settings` | `200` `BackupSettings`; body `{storage_id?, limit?}` | `422` |

`backups.download` gives away every file of the server, and `backups.restore` replaces every file, so neither
follows from `files.read` or `files.write`.

**A backup** has `id`, `name`, `status` (`running`, `complete` or `failed`), `locked`, `size_bytes`, `sha256`,
`storage` (`{id, name}`, or null for the node's own disk), `scheduled`, `created_by`, `log`, `created_at`,
`finished_at` and `progress`. One that is being deleted is no longer listed.

**Settings.** `storage_id` null is the node's own disk. A server may use the panel's storage and that of its
owner; any other is a `422` on `storage_id`. A person's own storage may be chosen only by that person. `limit`,
0 to 100 and 10 by default, is changed by admins only (`403`). `BackupSettings` lists the storage the caller may
choose. A change is for later backups; those already made stay where they are.

## Making one

- It holds everything in the server's directory: files, empty directories and links, with their modes and
  modification times. Links are stored as links and never followed. Pipes, sockets and devices are left out.
- It is a `.tar.gz`. Its SHA-256 is of the archive, counted as it is written.
- A running server may be backed up. A file that changes meanwhile is stored as it was read, and `log` names up
  to 100 such files.
- One backup, compress or extract runs per server at a time, else `409 conflict`. It is also a `409` while the
  server is being installed, restored or deleted.
- `Idempotency-Key` works as it does for creating a server.
- **Limit.** Complete backups count. When a new one is complete and there are more than the limit, the oldest
  unlocked ones are deleted. If all that count are locked, creating is `409 backup_limit`, as it is when the
  limit is 0. Nothing is deleted before the new one is complete.
- A failed or cancelled one leaves nothing stored. Of failed ones the latest 10 are listed.
- On the node's own disk it does not count towards the server's disk limit. It fails when less than 5% of that
  disk, or 1 GiB, would be left free.

## Restoring

- The server must be `offline`, `crashed` or `install_failed`, with no other work on it, else `409 conflict`.
  Until it ends nothing can start or change the server. The server is `offline` after one that worked.
- The server then holds exactly what the backup holds: files made since are gone.
- The archive is unpacked beside the server's files and its SHA-256 compared with the one the panel stored.
  Only then do they change places. A restore that fails before that, for whatever reason, leaves the files as
  they were. One cut short while they change places is finished when the daemon starts again.
- An archive is not trusted more than one that a person uploads: the same path rules, and the server's disk
  limit. An entry that leads outside fails the restore.

## Deleting

A deleted backup is gone from the list at once. What is stored is removed after, and tried again until it
worked, so nothing is left behind when a node or storage cannot be reached. Deleting a server deletes its
backups, locked ones too.

## Storage

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `GET`, `POST /admin/backup-storage` | admins | `200` list, `201` `BackupStorage` | `409 name_taken`, `422`, `429` |
| `PATCH`, `DELETE /admin/backup-storage/{id}` | admins | `200`, `204` | `409 name_taken`, `409 storage_in_use`, `422`, `429` |
| `POST /admin/backup-storage/{id}/test` | admins | `200` `{ok, problem}` | `429` |
| the same under `/account/backup-storage` | the person | the same | the same, and `409 conflict` past 10 |

- API keys get `403` on those under `/account`, as on the rest of it.
- The body is `{name, endpoint, region, bucket, prefix, path_style, access_key_id, secret_access_key}`. The
  secret is stored encrypted, bound to the storage's ID, and never sent back: `secret_set` says whether there is
  one. Changing `endpoint` needs the secret again (`422`), or it could be sent to someone else's address.
- Making, changing and testing count together towards the `429`, 10 in 15 minutes for each person.
- Making or changing one first writes, reads and deletes a small object. If that fails, it is a `422` that names
  the field when it can be told, and nothing is stored.
- `endpoint`, `bucket` and `prefix` cannot change while backups are stored there: `409 storage_in_use`. Neither
  can the storage be deleted then, or while a server is set to use it.
- **Addresses.** A person's endpoint must be `https`, and neither the panel nor a node connects to it at a
  private, loopback, link-local, shared or other special address. That is checked on the address actually
  connected to, each time. Redirects are not followed. An admin's may be private and may be `http`.
- **Nodes never get a storage key.** The panel signs an address for one part of one object, good for an hour.
- A person who still has storage cannot be deleted: `409 user_in_use`. When a server gets another owner, or its
  storage no longer fits it, its setting goes back to the node's own disk.

## Recorded

In area `data`: `backup.create`, `backup.delete`, `backup.update`, `backup.cancel`, `backup.restore`,
`backup.download`, `backup.settings`. In category `admin`: `backup_storage.create`, `backup_storage.update`,
`backup_storage.delete`, for a person's own too. Secrets are never recorded.

The target is the server, and `details.name` the backup's name, as it is after the change. `backup.update` also has
`locked` when that changed. `backup.settings` has no name, but `storage` (its name, null for the node's own disk) and
`limit`, each only when it changed. For `backup_storage.*` the target is the storage.
