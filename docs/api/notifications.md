# Notifications

Messages to Discord, email or a webhook when something goes wrong. Sign-in, origin checks and the error format are in
[`auth.md`](auth.md).

## Targets

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `GET`, `POST /admin/notifications` | admins | `200` list, `201` `NotificationTarget` | `409 conflict` past 20, `422` |
| `PATCH`, `DELETE /admin/notifications/{id}` | admins | `200`, `204` | `422` |
| `POST /admin/notifications/{id}/test` | admins | `200` `{ok, problem}` | `429` |
| the same under `/account/notifications` | the person | the same | the same, with 10 |

- Those of the panel hear about every server and node. A person's own hear about the servers that person owns.
- The body is `{name, channel, address, events, enabled}`; in a `PATCH` each is optional, but `channel` cannot change.
  `name` is 1 to 64 characters.
- `channel` and `address`:
  - `discord`: a webhook address, `https://discord.com/api/webhooks/<id>/<token>` (also with `discordapp.com`,
    `ptb.` or `canary.`, and with `/api/v10/`). Anything else is a `422` on `address`.
  - `webhook`: any `https` address, without a user name or password in it.
  - `email`: for the panel, any address. For a person it is null, and mail goes to the account's address while that is
    confirmed: otherwise `422` on `address`. Without email set up on the panel it is a `422` on `channel`.
- `events` is one or more of `server.crashed`, `backup.failed`, `disk.low`, `resource.high`, `maintenance` and
  `node.offline`. The last is for the panel's targets only: `422` on `events` in a person's.
- A `NotificationTarget` has `id`, `name`, `channel`, `address_hint`, `events`, `enabled`, `last_sent_at`, `problem` and,
  only in the answer that makes a webhook, `secret`. The address of a webhook is itself a secret: it is stored encrypted,
  bound to the target's ID, and never sent back. `address_hint` is its host name and last four characters, or the
  email address.
- API keys get `403` on those under `/account`. Those of others are `404`.
- Tests count towards a `429`, 10 in 15 minutes for each person.

## When something is sent

Each happening is stored once and sent once to each target that wants it, also when the panel restarts in between.

| Event | Sent when | Again only after |
| --- | --- | --- |
| `server.crashed` | the server becomes `crashed` | it has run for 10 minutes without a crash |
| `backup.failed` | a backup fails for a reason other than being cancelled | each failed backup is one |
| `disk.low` | a server's files reach 90% of its disk limit, or a node's disk 90% of its size | it was below 85% |
| `resource.high` | an [alert](history.md) of a server has been true for its whole time | it has cleared |
| `maintenance` | a banner that asks for it begins ([`extensions.md`](extensions.md)) | each banner is one |
| `node.offline` | a node that was online has been away for 2 minutes | it has been online again |

- A server that crashes again and again while it restarts by itself is one happening.
- Turning a target on, or making one, sends nothing about what is already the case.
- Nothing is sent for a node that was revoked or never enrolled, nor for the servers on a node that is away.
- After the panel starts it waits 2 minutes for its nodes before it calls any of them offline. A node that went away
  while the panel was off is reported once.
- A suspended server still counts: its owner may want to know that a backup failed.

## Sending

- What failed is tried again after 1, 5 and 30 minutes, and then given up; `problem` says why. An answer of 429 waits as
  long as `retry-after` says, up to an hour. `404` or `410` from a webhook turns the target off at once.
- Up to 20 messages a minute go to one target. What comes on top of that is sent as one message that says how many
  there were and names the first ten.
- Requests take at most 10 seconds, follow no redirect and are refused at any private, loopback, link-local, shared or
  other special address, for an admin's target too. That is checked on the address actually connected to.
- **Discord:** one embed with a title, a sentence and a link to the server in the panel when the panel's public address is
  known. `allowed_mentions` is empty, so that a server's name cannot call `@everyone`. Texts are cut to Discord's limits.
- **Webhook:** `POST` with JSON `{id, event, at, subject: {kind, id, name}, title, text, url}`, where `kind` is `server`,
  `backup` or `node`. It is signed as [Standard Webhooks](https://www.standardwebhooks.com) describes: `webhook-id`,
  `webhook-timestamp` and `webhook-signature`, `v1,` and the base64 HMAC-SHA256 of `{id}.{timestamp}.{body}`. The secret
  begins with `whsec_` and is shown once. A message sent again keeps its ID.
- **Email:** the panel's plain letter layout, with the same title, sentence and link.
- Nothing from a server's console or files goes into a message. For a crash the text has the exit code or that memory ran
  out, for a backup its name and the reason in the panel's own words.

A delivered or abandoned message is deleted after 7 days. Deleting a target, server or account deletes what is waiting.

## Recorded

In category `admin`, for a person's own too: `notification.create`, `notification.update`, `notification.delete`, with
the target of kind `notification_target` and `details.channel`. Addresses are never recorded.
