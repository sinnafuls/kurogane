# Self-service servers

A budget lets a person who is no admin make and resize servers of their own. The budget is part of the panel and holds for
every way in; the bundled extension `self-service` is the pages. Sign-in and errors are in [`auth.md`](auth.md), servers in
[`servers.md`](servers.md), extensions in [`extensions.md`](extensions.md).

## The budget

`{servers, memory_bytes, cpu_percent, disk_bytes, node_ids, group_ids, root_installs, may_delete}`

- `servers` is 0 to 100. `memory_bytes`, `cpu_percent` and `disk_bytes` are totals, each a number or null for no limit.
- `node_ids` are the nodes they may use, at least one. `group_ids` are the template groups, or null for all.
- `root_installs`, false unless given: whether they may use templates whose install runs as root.
- `may_delete`, false unless given: whether they may delete servers that they made themselves. Otherwise only admins delete.
- Someone without a budget can make nothing, as before. An admin's own servers have no budget.

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `GET /admin/budgets` | admins | `200` list of `{user: {id, username}, budget, used}` | |
| `PUT /admin/users/{id}/budget` | admins | `200` `{budget, used}` | `404`, `422`, also for an admin |
| `DELETE /admin/users/{id}/budget` | admins | `204`; their servers stay | |
| `GET /account/budget` | anyone signed in | `200` `{budget, used}`, `budget` null without one | |

`used` is `{servers, memory_bytes, cpu_percent, disk_bytes}` over **all servers they own**, those an admin made for them too, and
those being deleted until they are gone.

## Where it holds

**When a person makes a server or raises its limits, that has to fit their budget**, whether from the pages, the API or an
extension. **It does not bind admins**: they copy and import servers for someone, give them one and change its limits
whatever that person's budget says.

- It is `409 budget_full`, which names what is short and how much is left.
- What an admin gives still counts as used. When that is more than the budget, or the budget is lowered below what is used,
  nothing is stopped or shrunk, but the person can raise and make nothing until it fits. Lowering a server's limits is always
  possible.
- The budget's row is locked, and what is used is counted after that, **in the transaction that stores the server**. Two requests at
  once cannot both take the last of it. Whoever locks more than one takes servers first, then the budget, then nodes.
- A server has no "unlimited": a value that is missing, null, 0, negative or too large is a `422` on its field, never "no limit".
- A person who becomes an admin has no budget from then on, and none comes back with the loss of that.
- The node's own limits hold as well (`409 node_full`).
- `group_ids` limit what is **made**. A later change of software or a modpack on an existing server may move it to a bundled
  template of another group.
- `root_installs` also holds afterwards: a change of software only leads to bundled templates, none of which installs as root, and
  a rollback to an earlier template that does is `403` to everyone but an admin when the owner's budget does not allow it.
  Upgrading a template is for admins. A server that an admin already put on such a template can still be reinstalled. An owner
  without a budget is not held to this, so taking a budget away lifts it for the servers that person has.

## Making and changing one

`POST /servers` and `PATCH /servers/{id}/limits` are for those with a budget too.

- `POST /servers` for a person who is no admin: they are the owner. `node_id` has to be in `node_ids`, and the template's group in
  `group_ids`, else `422` on the field as if it did not exist. `port` is `403`: they get the lowest free one. Otherwise it is as for an admin, with
  the same `Idempotency-Key`. At most 5 a minute for a person. For someone without a budget it stays `404`.
- The template groups and nodes are looked at again in the transaction.
- `PATCH /servers/{id}/limits`, body any of `memory_bytes`, `cpu_percent`, `disk_bytes`: for the owner with a budget, `403` for members and for
  an owner without one. It takes effect as for an admin. `disk_bytes` below what the server uses now is `409 conflict`. Not while suspended.
- `GET /account/server-options` is `{nodes: [{id, name}], groups: [{id, name, templates}]}`: only what they may choose, with of each template what the
  form needs, and none of its hidden settings' values, install script or startup command.
- `DELETE /servers/{id}` with `may_delete`: only for the owner, only one they made this way and still own, not while suspended, with the name typed as for admins.
  That is asked again with the server locked. Moving a server stays for admins.
- An API key needs the new scope `servers.create` for making one, `servers.resize` for limits; one that is limited to some servers makes none.
- Backups, databases and extra ports get the panel's defaults, and stay for admins to change.

Recorded as `server.create`, `server.settings` and `server.delete`, by the person. In category `admin`: `budget.set` and `budget.remove`, with target
the user and `details` as the budget.

## For the extension

A new slot `person.page`: a page of its own for whoever is signed in, in the sidebar, with `title`. A new grant `servers.own`. Its calls are
without a server, by a person, and never by a schedule or an event.

| `call` | Who | Answer |
| --- | --- | --- |
| `own.budget` | anyone | `{budget, used}` |
| `own.options` | with a budget | as `GET /account/server-options` |
| `own.list` | with a budget | the servers they own: `[{id, name, state, limits, disk_used_bytes, may_delete}]` |
| `own.create` `{server, key}` | with a budget | the server's ID; `key` as `Idempotency-Key` |
| `own.resize` `{id, limits}` | with a budget | null |
| `own.delete` `{id, name}` | with `may_delete` | null |
| `budget.list`, `budget.set` `{user_id, budget}`, `budget.remove` `{user_id}`, `budget.people` `{search}`, `budget.choices` | admins, not by an API key | as the requests above; names only, no addresses |

- `POST /extensions/{ext}/call` runs a module for a person without a server; `person` is then `{"admin", "permissions": []}`. It is
  `404` for an extension without a `person.page`. The limit of calls for a person counts these too.
- `GET /extensions` lists the `person.page` slots of the extensions that are on: `{items: Slot[]}`.
- In both, a frame gets `server: null`. The page can open the new server with `open`.
- The calls go through the same code as the requests, with the caller's own rights. With the extension off, the requests still work and the budgets still hold.
