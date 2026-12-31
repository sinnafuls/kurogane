# Members and audit log contract

Who a server is shared with, and the record of what people did. Who may see a server, pages and the naming of
fields are in [`servers.md`](servers.md); API keys are in [`accounts.md`](accounts.md).

## Members

All are under `/api/v1/servers/{id}`. Admins and the server's owner have `members.manage`, and it can
be granted.

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `GET /members` | `members.manage` | `200`, list of `Member`, the owner first | |
| `POST /members` | `members.manage` | `201` `Member`; body `{login, permissions}` | `409 conflict`, `422`, `429` |
| `PATCH /members/{user_id}` | `members.manage` | `200` `Member`; body `{permissions}` | `404`, `422` |
| `DELETE /members/{user_id}` | `members.manage`, or the member themselves | `204` | `404`, `409 conflict` |

- `login` is an exact username or email address, in any letter case. One that nobody has is a `422` on
  `login`. Each person may have 10 such misses in 15 minutes, then it is `429`, so that this cannot be used to
  find out who has an account. The owner, or someone who is a member already, is a `409`.
- `permissions` replaces the whole list and needs at least one. `server.delete` cannot be granted: `422` on
  `permissions`.
- Nobody grants what they do not hold themselves. Only admins grant `startup.command`. A list that adds
  something the caller may not grant is a `422` on `permissions`; what the member already has may stay in it.
- The owner and admins can take anything away. A member who manages others can take away only what they hold,
  cannot remove someone who has more than they do, and cannot change their own permissions: `403`.
- The owner is in the list, and has everything but `server.delete` and `startup.command` without being granted
  it. An admin may `PATCH` the owner with `["startup.command"]` or `[]`, and nothing else; for others that is
  `403`. Deleting the owner is a `409`.
- `Member.is_owner` marks the owner. `Member.email` is null for everyone but admins.
- A member who loses access loses open consoles, transfers and SFTP sessions within 5 seconds, and their SFTP
  password for the server is deleted.

An API key acts here with what the key may do, not with what its owner may. Without `members.manage` it cannot
remove its owner's own membership either: `403`.

## Audit log

| Request | Who | Success |
| --- | --- | --- |
| `GET /admin/audit-log` | admins, `404` for others | `200`, page of `AuditEntry` |
| `GET /admin/audit-log/export` | admins, `404` for others | `200`, CSV |
| `GET /servers/{id}/activity` | `activity.read` | `200`, page of `AuditEntry` |
| `GET /servers/{id}/activity/export` | `activity.read` | `200`, CSV |

`category` narrows the audit log to `sign_in`, `admin`, `key` or `server`, and the activity to `power`,
`files`, `console`, `settings` or `data`. `q` is part of a name, action, target or address, 100 characters at most.
Entries come newest first. Pages have `total`, the number that match, or null above 10,000. An export has the
newest 50,000 that match. A search that takes the database longer than 5 seconds is `503 unavailable`.

**An entry** has the time, who did it, the `action`, what it was done to, and the address it came from. Names
are kept as they were then, so an entry still reads right after a server or person is gone. `actor.kind` is
`user`, `api_key` (with the key's name and its owner), `system`, `node`, or `unknown` for a failed sign-in.

**Recorded:**

| Category | Actions |
| --- | --- |
| `sign_in` | `auth.login`, `auth.login_failed`, `auth.logout`, `auth.password_reset` |
| `key` | `api_key.create`, `api_key.revoke` |
| `admin` | `user.invite`, `user.invite_withdraw`, `user.join`, `user.update`, `user.delete`, `user.reset_link`, `user.two_factor_remove`, `user.sessions_end`, `account.avatar`, `account.avatar_remove`, `account.password`, `account.two_factor_on`, `account.two_factor_off`, `account.recovery_codes`, `account.sessions_end`, `settings.sign_in`, `node.create`, `node.delete`, `node.enroll`, `node.revoke`, `node.token`, `node.allocations`, `template.create`, `template.update`, `template.delete`, `template.group`, `template_group.create`, `template_group.update`, `template_group.delete`, `template_group.order`, `database_host.create`, `database_host.update`, `database_host.delete`, `backup_storage.create`, `backup_storage.update`, `backup_storage.delete`, `migration.connect`, `user.migrate`, `status.settings`, `status.servers`, `status.incident`, `status.incident_remove`, `private_network.create`, `private_network.update`, `private_network.delete`, `budget.set`, `budget.remove` |
| `server` | `server.create`, `server.delete`, and all below |
| `server`, `power` | `power.start`, `power.stop`, `power.restart`, `power.kill`, `server.crash`, `server.crash_restart` |
| `server`, `files` | `files.write`, `files.create_directory`, `files.rename`, `files.delete`, `files.compress`, `files.extract`, `files.download`, `sftp.login`, `sftp.password`, `sftp.password_delete`, `world.reset`, `world.import`, `world.use`, `config.update`, `icon.update`, `icon.remove`, `log.share`, `trash.restore`, `trash.empty`, `git.link`, `git.update`, `git.unlink`, `git.confirm_host`, `git.secret`, `git.deploy` |
| `server`, `console` | `console.command`, `player.kick`, `player.ban`, `player.unban`, `player.op`, `player.deop`, `player.whitelist`, `player.unwhitelist`, `player.message`, `player.teleport`, `votifier.test` |
| `server`, `settings` | `server.reinstall`, `startup.update`, `server.upgrade`, `member.add`, `member.update`, `member.remove`, `schedule.create`, `schedule.update`, `schedule.delete`, `schedule.run`, `server.sleep`, `server.clone`, `server.import`, `alert.create`, `alert.update`, `alert.delete`, `private_network.join`, `private_network.leave` |
| `server`, `data` | `backup.create`, `backup.delete`, `backup.update`, `backup.cancel`, `backup.restore`, `backup.download`, `backup.settings`, `database.create`, `database.delete`, `database.password`, `database.password_view`, `database.settings`, `database.export`, `database.import` |

- A change and its entry are stored in one transaction. What a node carries out is recorded when the panel has
  accepted the request, before it is sent. Nothing that was refused is recorded, except a failed sign-in,
  and neither is a request that changed nothing.
  What a node reports, such as a crash, is stored even if its entry cannot be; the panel's own log then says so.
- Never recorded: passwords, codes, keys, tokens, the content of files, and values of variables, of which only
  the names are kept. A console command is recorded as it was typed, up to 1,024 characters.
- `auth.login_failed` names the account when there is one, and otherwise says only that nobody has that name,
  since people type passwords into the wrong field. Tries past the rate limit are not recorded. Of names that
  nobody has, one try per address and 1,000 in all are recorded in 15 minutes, so that strangers cannot fill
  the log; the panel's own log says when some were left out.
- What is done in a file over SFTP is not recorded one by one; the sign-in is.
- In a server's activity, `ip` is null for everyone but the owner and admins.
- Entries are kept for 365 days; the panel then deletes them, within about an hour. The database refuses to change
  any entry, and to delete a newer one. Export the log to keep it for longer.

**Target.** For `member.*` it is the person, and `details.server` names the server. For every other action in the
category `server` it is the server.

**Details.** `details` is an object with only these keys, each left out when it does not apply:

| Actions | Keys |
| --- | --- |
| `auth.login` | `two_factor`: true or false; `recovery_code`: true |
| `auth.login_failed` | `reason`: `password`, `code` or `unknown_name` |
| `files.delete`, also | `permanent`: true, when it did not go to the trash |
| `server.import` | `host` |
| `server.clone` | `from`, `to`: the two servers' names |
| `private_network.*` | `network`: its name; `alias`, on `private_network.join` |
| `trash.*` | `count`: how many items; none when everything was emptied |
| `files.*`, except `files.rename` | `paths`: the first 20, starting with `/` as in the API; `count`: how many there were |
| `files.rename` | `from`, `to`, in the same form |
| `console.command` | `command` |
| `votifier.test` | `port`, `player`, `service`, `extension`; never the token |
| `status.*` | `extension`; `on` of `status.settings`; `servers`: how many; `incident`: its title; `state`, of `status.incident` |
| `player.*` | `player`: the name; turning the whitelist on or off is `player.whitelist` with `enabled` |
| `world.*` | `name`: the world's; `dimension` when only one was reset |
| `config.update` | `path`; `keys`: the first 100 that changed, their parts joined with dots |
| `log.share` | `path` |
| `budget.*` | the budget: `servers`, `memory_bytes`, `cpu_percent`, `disk_bytes`, `node_ids`, `group_ids`, `root_installs`, `may_delete` |
| `budget.*`, `server.create`, `server.settings`, `server.delete`, asked through an extension | also `extension` |
| `startup.update`, `server.upgrade` | `variables`: names, without hidden ones; `hidden`: how many of those; `image`; `command`: true; `version` |
| `backup.*`, except `backup.settings` | `name`: the backup's, after the change; `schedule`: the name of the one that made it; `locked`, when that changed |
| `backup.settings` | `storage`: its name, or null for the node's own disk; `limit`; each when it changed |
| `member.*` | `server`: its name then; `added`, `removed`: permissions |
| `alert.*` | `metric`, `percent`, `minutes`: the alert's, after the change |
| `schedule.*` | `name`: the schedule's; `enabled` on `schedule.update`, when that changed |
| What a schedule does, by the panel itself | those of the action, and `schedule`: its name |
| `user.invite`, `user.update`, `user.join` | `is_admin` |
| `api_key.create` | `permissions`, `servers`: how many, or null for all; `admin`; `scopes`, when it has any |
| `settings.sign_in` | `require_two_factor`, `invite_days` |
| `node.allocations` | `ip`, `ports` |
| `migration.connect` | `host`: the other panel's |
| `server.create`, of a server that was copied from another panel | `from`: that panel's host |
| `database.*`, except `database.settings` | `name`: the database's, as it is on the host |
| `database.settings` | `limit` |

**CSV** has a header row, UTF-8 and RFC 4180 quoting. A cell that a spreadsheet would run as a formula, one
starting with `=`, `+`, `-`, `@`, a tab or a carriage return, gets a `'` in front.
