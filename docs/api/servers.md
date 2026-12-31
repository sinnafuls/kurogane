# Servers contract

What the node, template and server endpoints do, precisely enough to write tests from. Files and
SFTP are in [`files.md`](files.md); templates and startup settings are in
[`templates.md`](templates.md). Sign-in, origin checks, response headers and the error format are in [`auth.md`](auth.md).

## Endpoints

All are under `/api/v1` and need a session (`401 unauthenticated`). Those under `/admin` answer
`404 not_found` to anyone who is not an admin.

| Request | Success | Errors besides 401, 403 origin and 404 |
| --- | --- | --- |
| `GET /admin/nodes` | `200`, page of `Node` | |
| `POST /admin/nodes` | `201` `{node, enrollment}` | `409 name_taken`, `422` |
| `GET /admin/nodes/{id}` | `200` `Node` | |
| `DELETE /admin/nodes/{id}` | `204` | `409 node_in_use` while it has servers |
| `POST /admin/nodes/{id}/enrollment` | `201` `Enrollment`; replaces any open token | `409 already_enrolled` until revoked |
| `POST /admin/nodes/{id}/revoke` | `204`; the node's connection closes at once | |
| `GET /admin/nodes/{id}/allocations` | `200`, page of `Allocation` | |
| `POST /admin/nodes/{id}/allocations` | `201`; body `{ip, ports: "25565-25570"}`, at most 1000 ports, each added for TCP and UDP; ones that exist are left alone | `422` |
| `GET /servers` | `200`, page of `Server`: all for an admin, their own and those shared with them for others | |
| `POST /servers` | `202` `{server, job}`; admins, and people with a [budget](self-service.md); `404` for others | `429 rate_limited`, `409 budget_full`, `409 node_full`, `409 port_taken`, `409 idempotency_mismatch`, `409 conflict`, `422`, `503 node_offline` |
| `GET /servers/{id}` | `200` `Server` | |
| `PATCH /servers/{id}/limits` | `200` `Server`; the owner, with a budget; body `{memory_bytes?, cpu_percent?, disk_bytes?}` | `403 forbidden`, `409 budget_full`, `409 node_full`, `409 conflict` below the disk space in use, `422` |
| `DELETE /servers/{id}` | `202` `{job}`; admins, and an owner whose budget allows it; body `{name}` must match | `409 conflict`, `422`, `503 node_offline` |
| `POST /servers/{id}/power` | `202`, no body; `{action}` is `start`, `stop`, `restart` or `kill` | `409 conflict`, `503 node_offline` |
| `POST /servers/{id}/reinstall` | `202` `{job}`; body `{name}` must match | `409 conflict`, `422`, `503 node_offline` |
| `GET /jobs/{id}` | `200` `Job`, to those who can see its server; admins only once it is deleted | |
| `GET /servers/{id}/ws` | `101`, see below | `403 origin_mismatch`, `403 forbidden`, `429 rate_limited` past 20 open sockets per user |

A server the caller may not see is `404`, the same as one that does not exist. One they may see but
not act on, such as their own while suspended, is `403 forbidden`. So deleting a server is `403` for
an owner who may not delete it and `404` for a stranger.

Someone a server is shared with may do what they were granted and nothing else, and never delete the
server, or through a budget as below. Nobody but an admin may do anything with a suspended one.

`Server.permissions` lists what the caller may do now. `server.delete` is in it for admins, and for
an owner who made the server through their budget, still owns it, and whose budget allows deleting.
`startup.command` for owners and members only when an admin granted it.

**Field names.** A `422` names fields as the body does, with dots for nesting: `name`, `template_id`,
`node_id`, `port`, `image`, `limits.memory_bytes`, `limits.cpu_percent`, `limits.disk_bytes` and
`variables.KEY` for a server; `name` and `public_address` for a node; `ip` and `ports` for
allocations; `name` for a confirmation. An unknown template or node in the body is a `422`, not a `404`.

**Pages.** `?limit=` is 1 to 100, 50 by default; `?cursor=` is `next_cursor` from the page before.
A bad value of either is a `422`. The body is `{items, next_cursor}`, and `next_cursor` is null on the last page. Newest first.

**States.** `Server.state` is a lifecycle state, or `unknown` while the node is offline. `Server.asleep` is described in [`more-tools.md`](more-tools.md). `Node.state`
is `pending` (never enrolled, or revoked), `online` or `offline` (no heartbeat for 30 seconds).

**Names.** A server's name is 1 to 64 characters after trimming. Control characters, line and
paragraph separators, direction marks and overrides, and zero-width or other invisible characters are a
`422` on `name`. A zero width joiner is accepted only between two emoji. A number that does not fit
`port` or a limit is a `422` on that field, like any other value out of range.

**Budgets.** Whoever stores a server, gives it to someone or raises its limits, admins included, is
refused with `409 budget_full` when the owner has a budget without room for it. See
[`self-service.md`](self-service.md).

**Creating.** The body names the template, node, primary port, limits and variables. Without a port
the lowest free one is used. The primary port takes both the TCP and UDP allocation. A variable that
the template does not define, or whose value breaks its rules, is a `422` on `variables.KEY`. The
server is installed and then started. `Idempotency-Key` may be sent: the same key and body within a
day give the same answer and create nothing; the same key with another body is `409
idempotency_mismatch`. Once that server has been deleted, a repeat is `409 conflict` and still creates
nothing: a new server needs a new key. A server is carried on with even if the caller goes away, and a
repeat carries on with one whose install was never sent.

**Deleting.** A delete interrupts an install or reinstall that is under way: that job ends as `failed`
and the delete job takes its place. It is `409 conflict` only when the server is already being deleted.

**Reinstalling.** It is `409 conflict` while an archive is being packed or unpacked on the server.

**Power.** `202` means the node accepted the action. An action the state does not allow, or one sent
while another is under way, is `409`. Kill always goes through while the server is live. Stop and kill are
also accepted while a crashed server waits for its automatic restart, which they cancel.

## Console socket

`GET /servers/{id}/ws` upgrades to a WebSocket. It needs the session cookie, `console.read`, and an
`Origin` equal to the panel's own, even though it is a `GET`: any request under `/api` with an
`Upgrade` header is held to that, before anything else is looked at. An API key in an
`Authorization: Bearer` header takes the place of both the cookie and the `Origin`. `?after=SEQ`
resumes after that line. A malformed query is `400 bad_request`, and an `after` that is not a number
is `422`.
Every message is one JSON object in a text frame, told apart by `type`.

From the panel:

| `type` | Fields |
| --- | --- |
| `console` | `lines`: array of `{seq, at, source, text}`; `source` is `server`, `install` or `daemon` |
| `skipped` | `count`: lines this browser will not get |
| `stats` | `at`, `cpu_percent`, `memory_bytes`, `network_bytes_per_second`, `disk_bytes` |
| `state` | `state`, `changed_at`, `started_at`, `exit_code`, `out_of_memory`, `problem`, `asleep` |
| `job` | `job`: a `Job` |
| `error` | `code`, `detail`; about the last `command` |

From the browser: `{"type": "command", "text": "say hi"}`, needing `console.write`. The text is one
line of 1 to 1024 characters with no control characters. Other text never reaches the node: it is
answered with an `error` of code `validation_failed`, and the socket stays open.

- On connect: one `state`, one `job` with the latest install, reinstall, delete, move or import, if there
  was one, also when it is over, then the last 500 lines, or those after `after`. If some of those are no
  longer held, a `skipped` comes first. Then live messages.
- `seq` rises by one per line, so a client that has seen a line ignores it if it comes again.
- `text` is untrusted output. Times are RFC 3339.
- A slow browser loses lines and gets `skipped`; it never holds up the server or other browsers.
- A message that is not understood, or over 8 KiB, closes the socket with 1008. So does losing the
  session or access, within 5 seconds. A restart of the panel closes it with 1012. Clients
  reconnect after anything but 1008.
