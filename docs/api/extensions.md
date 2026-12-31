# Extensions

Tools that are added to the panel without changing it. Sign-in, origin checks and the error format are in
[`auth.md`](auth.md). This is version 1 of the interface: later versions add grants, events and calls, and do not change
these.

## The package

A `.zip` of at most 8 MiB, 32 MiB unpacked and 200 files, with:

- `extension.json`, the manifest
- `server.wasm`, optional: a WebAssembly module, see below
- `ui/`, optional: files for the frames. Only `html`, `js`, `css`, `svg`, `png` and `woff2`

Paths that are absolute, hold `..`, are links or appear twice are refused.

```json
{
  "api": 1,
  "id": "quick-commands",
  "name": "Quick commands",
  "version": "1.0.0",
  "description": "Saved commands and links under the console.",
  "author": "Kurogane",
  "licence": "AGPL-3.0-only",
  "grants": ["console.write", "players.read", "storage"],
  "events": ["server.crashed"],
  "slots": [
    { "slot": "console.below", "page": "ui/chips.html" },
    { "slot": "server.tab", "page": "ui/manage.html", "title": "Quick commands", "permission": "console.write" }
  ],
  "actions": [{ "id": "clean", "title": "Clean up" }],
  "settings": [{ "key": "defaults", "label": "Default commands", "kind": "boolean", "default": true }]
}
```

- `id` is `a-z`, `0-9` and `-`, 3 to 40 characters, not `inspect` or `bundled`, and cannot change. `version` is semantic.
- At most 10 slots, 20 actions and 50 settings. `extension.json` is at most 64 KiB.
- An unknown `api`, grant, event, slot or field is refused with a message that names it, so an extension for a newer panel
  never runs with something missing.
- `slots`: `console.below`, a row under the console, one per extension; `server.tab`, a page of a server, needing
  `permission`; `admin.page`, a page for admins; `person.page`, a page for whoever is signed in
  ([`self-service.md`](self-service.md#for-the-extension)).
- `wipes`, with the grant `wipe` only: see [`rust.md`](rust.md#wipes). The approval page lists their patterns.
- `settings` are set by admins: `kind` is `text` (at most 1000 characters), `boolean` or `number`. They are not for secrets.

## Grants

An admin sees the list in plain words and approves it when installing. A grant names its target, and nothing else is
reachable: there is no file access, no network, no environment and no clock beyond the time of the call.

| Grant | Allows |
| --- | --- |
| `storage` | Keep values of its own, for each server and for the panel |
| `server.read` | The server's name, state, address, template and capabilities |
| `console.write` | Send one line to the console of the server of the call |
| `power` | Start, stop, restart or kill the server of the call |
| `players.read` | Names of the players online on the server of the call |
| `server.query` | Ask the server of the call who plays, at one of its own ports |
| `server.votifier` | Send a test vote to one of the ports of the server of the call |
| `console.read` | Be told of console lines that begin with a phrase from the manifest |
| `image.write` | Switch the server of the call to another image that its template offers |
| `banners` | Show banners to everyone, or to those with servers on a node or of a template |
| `wipe` | Stop a server, back it up and remove the files that the manifest's `wipes` name ([`rust.md`](rust.md#wipes)) |
| `git` | Fetch Git repositories into a server’s folders, with keys the panel keeps ([`git.md`](git.md)) |
| `servers.own` | Let people make and resize servers within their budget, and admins set budgets ([`self-service.md`](self-service.md)) |
| `status` | Let admins choose what the public status page shows ([`status-page.md`](status-page.md)) |

- A grant is a ceiling, not a right. In a call made by a person, what is done also needs **that person's** permission on
  that server: `console.write`, `power.*`, `files.read` for the players. It is recorded in the audit log as theirs, with
  `details.extension`.
- A scheduled action runs as the panel. Whoever saves or runs the schedule needs the permissions of every grant that the
  extension has, as for the other steps of a schedule. An update that adds a grant stops such steps, with a clear reason,
  until someone saves the schedule again. So does removing the extension and installing it again.
- In an event nobody is acting. Only `storage` and `server.read` work then.
- A call is about one server at most. An extension cannot name another one.

## The module

A core WebAssembly module without WASI. It exports:

- `memory`
- `alloc(len: i32) -> i32`
- `handle(ptr: i32, len: i32) -> i64`: takes a JSON request, returns a JSON answer as `ptr << 32 | len`

It may import only `kurogane_v1.call(ptr: i32, len: i32) -> i64`, with JSON both ways in the same form. Any other import is
refused at installation.

Requests are one of:

- `{"kind": "call", "method", "input", "person", "server", "settings", "now"}`
- `{"kind": "action", "action", "person": null, "server", "settings", "now"}`
- `{"kind": "event", "event", "data", "person": null, "server", "settings", "now"}`

`now` is an RFC 3339 time. `server` is null without a server. With one it is `{"id"}`, and with the grant `server.read`
`{"id", "name", "state", "capabilities", "address", "template": {"id", "name"}, "ports": [{"port", "protocol", "primary"}]}`,
where `address` is the `host:port` that the server's page shows and `protocol` is `tcp` or `udp`.

`person` is `{"admin": bool, "permissions": [...]}` in a call: what that person may do on the server of the call, decided
as for the panel's own endpoints, so an API key's limits and a suspended server count. An admin has all of them. A call
without a server has an empty list, and `admin` says whether the person is an admin: always from an admin's page, and from a
`person.page` only for admins, so **a module must not take such a call for an admin's**. `admin` is false for an API key that
is limited to some servers. There is no name and no ID.

**A module must check `person` itself before it stores or changes anything.** The `permission` of a slot only hides the
page: whoever sees the server can send a call. The panel checks `person`'s permissions for `console.send`, `power` and
`players.list`, but what is stored is the module's to guard.

Answers: `{"ok": value}` or `{"error": "text for the person"}`.

Host calls: `{"call": name, ...}`, answered with `{"ok": value}` or `{"error": {"code", "message"}}`, with the panel's
error codes (`forbidden`, `validation_failed`, `conflict`, `not_found` and so on). A question with an unknown field or call
is answered `bad_request`.

| `call` | Input | Answer |
| --- | --- | --- |
| `storage.get` | `scope` (`server` or `panel`), `key` | the value or null |
| `storage.set` | `scope`, `key`, `value`; null deletes | null |
| `storage.list` | `scope`, `prefix` | the keys |
| `console.send` | `line` | null |
| `power` | `action` | null |
| `players.list` | | names |
| `server.query` | `protocol` (`java`, `bedrock`, `source`, `fivem`), `port` or null for the primary one | `{online, max, map, name, version, players}` |
| `votifier.test` | `port`, `token`, `username`, `service` | null once the server has accepted the vote |
| `image.list` | | `[{label, image, current}]` |
| `image.set` | `image`, one of that list | null; it counts from the next start |
| `banner.choices` | | `{nodes: [{id, name}], templates: [{id, name}]}` |
| `banner.list` | | the banners of this extension |
| `banner.set` | a banner, see below | its `id` |
| `banner.remove` | `id` | null |
| `wipe.preview` | `wipe` | `{files: [{path, size_bytes}], digest}` ([`rust.md`](rust.md#wipes)) |
| `wipe.run` | `wipe`, `digest` (null for a schedule) | the ID of the change |
| `own.budget` | | `{budget, used}`; `budget` is null without one |
| `own.options` | | `{nodes, groups}`: what the person may choose from |
| `own.list` | | their servers: `[{id, name, state, limits, disk_used_bytes, may_delete}]` |
| `own.create` | `server` (the body of `POST /servers`), `key` (an `Idempotency-Key`) | the server's ID |
| `own.resize` | `id`, `limits` (the body of `PATCH /servers/{id}/limits`) | null |
| `own.delete` | `id`, `name` | null; only for a server that they may delete through their budget |
| `budget.list` | | `[{user, budget, used}]` |
| `budget.set` | `user_id`, `budget` | `{budget, used}` |
| `budget.remove` | `user_id` | null |
| `budget.people` | `search` | at most 20 who are no admin: `[{id, username}]` |
| `budget.choices` | | `{nodes: [{id, name}], groups: [{id, name}]}` |

The `own.*` and `budget.*` calls need `servers.own`, a person and no server; a schedule or an event is `forbidden`. They do what
the requests of [`self-service.md`](self-service.md) do, with that person's rights: `budget.*` is for admins and never for an
API key, and `own.budget` and `own.options` are not for keys either.

- Each run has a new instance, 64 MiB of memory, 1 second of computing and 10 seconds in all, 100 host calls and 1 MiB of
  answer. At most 4 run at once for each extension and 16 in all; more wait for up to 5 seconds, then `429`.
- A person makes at most 120 calls a minute to all extensions together, their API keys included; then `429`.
- A host call carries at most 512 KiB. A module has one memory, of 32 bits, at most 4 tables of 20000 elements, and no
  threads. `server.wasm` is at most 4 MiB, with at most 20000 functions, 256 KiB of code and 10000 locals in each and
  1000000 locals in all, so that compiling it ends.
- A run waits for nodes for at most 5 seconds in all, then `conflict`; what was sent still happens. `players.list` asks
  the node once in a run.
- Stored values are at most 64 KiB, keys at most 200 characters, and 1000 keys for each server and for the panel.
- `storage.set` with `scope` `panel` is for admins only when a person calls.
- A console line goes through the same check as a typed one: one line, no control characters, at most 1024.

### Asking a game

`server.query` and `votifier.test` are sent by the node to the server's own container, never to a name or an address that
the module gives. `port` has to be one of the server's ports, of the right protocol: UDP for `bedrock` and `source`, TCP
for the others; anything else is `validation_failed`. The person needs `console.read` for the first and `console.write` for
the second, because a vote may give a reward. Neither works while the server is not running.

- The node checks the port against the server's own ports again, waits at most 3 seconds and reads at most 256 KiB. No
  answer, or one that cannot be read, is `conflict`. The answers of one server and port are kept for 5 seconds.
- `online` and `max` are numbers, the others text or null. `players` is null when the game does not name them, and else
  `[{name, seconds}]`, at most 200, `seconds` null when it is not told. Texts are cut to 100 characters, without control
  characters or ones that change the direction of writing. They are still written by strangers: show them as text only.
- `votifier.test` speaks version 2 of the protocol, with the token of NuVotifier's settings. The token is passed on and
  neither stored nor logged. `username` is 1 to 16 of `A-Z`, `a-z`, `0-9` and `_`; `service` 1 to 64 characters.

### Being told of console lines

With `console.read` the manifest may have `phrases`: at most 100 of `{id, begins, source}`, `begins` 8 to 200
characters, `source` `server` (left out: this) or `daemon`. For a line that begins with one, the module gets the event `console.phrase` with `{phrase, line, at}`.

- Only lines of that `source` are looked at: what the game server itself wrote, or what the node says about it, such as
  why it stops it. Install output never is. A line is compared once the time and level in front are taken away. A player's
  chat begins with a name, so a phrase in it is never at the beginning.
- `line` is cut to 500 characters, and secrets are hidden in it as in a shared log, with the values of the template's hidden
  settings.
- Each phrase counts at most once a minute for each server.

### Banners

A banner is `{id, audience, kind, title, text, from, until, notify}`. `id` is null for a new one. `audience` is `{"to": "all"}`,
`{"to": "node", "id"}` or `{"to": "template", "id"}`; `kind` is `info`, `warning` or `maintenance`. `title` is 1 to 100
characters, `text` at most 1000. `from` and `until` are times, `until` after `from` and at most a year away. At most 50 for
each extension.

- Only an admin's call may set or remove one, and only in a call without a server.
- One for a node or a template is shown only to those who own a server there or are a member of one, admins included.
- `text` may have `**bold**`, `*italic*`, `` `code` ``, line breaks and `[links](https://...)`, with `https` or a path of the
  panel. The panel draws it itself. Everything else, HTML included, is shown as it is written.
- `notify` also sends `maintenance`, once, when it begins: for a node or a template to the notification targets of those who
  own a server there, for everyone to all people's targets, and to the panel's own targets each time. A changed banner is
  not sent again.
- They are gone when the extension is removed, and not shown while it is off or in safe mode.

| Request | Who | Success |
| --- | --- | --- |
| `GET /banners` | anyone signed in | `200` those shown to this person now: `[{id, kind, title, text, from, until}]` |
| `POST /banners/{id}/dismiss` | the same | `204`; it is not shown to this person again, until it is changed |

Changes are recorded in category `admin` as `banner.set` and `banner.remove`, with the target of kind `extension`.

## The frames

Files are served at `/extension-files/{hash}/{path}`, without sign-in: they are the same for everyone and hold no data.
`hash` is that of the package. Only the files under `ui/` of an extension that is on are served. Their policy is `sandbox allow-scripts; default-src 'none'`, with script, style, image and
font from that folder, inline styles, and `frame-ancestors 'self'`; `connect-src` stays `'none'`. The folder is written out with the panel's public address, because `'self'` matches
nothing in a frame without an origin. These files have no `X-Frame-Options` and no `Cross-Origin-Resource-Policy`, and
are asked for again each time. A page is served only to a frame (`Sec-Fetch-Dest: iframe`), and the other files neither to
a tab nor to the panel's own pages, so that none can pass for the panel. They carry
`Access-Control-Allow-Origin: *`, since a sandboxed frame has no origin of its own.

The panel shows a page in `<iframe sandbox="allow-scripts">`, never with `allow-same-origin`. After loading, the panel
sends one `MessagePort` with `{kurogane: 1, slot, server, person: {username, permissions}, theme, tokens}`; `server` is
`{id}`, or null on admin and person pages (a frame gets a name or an address from its module through `call`), and `tokens` is keyed
by CSS variable name, such as `--text`. The frame answers `{ready: true}` on the port. Frames can post to each other,
so take the port only from a message whose `source` is `parent`. Everything else goes over that
port as `{id, method, params}`, answered with `{id, ok}` or `{id, error: {code, message}}`:

| Method | Does |
| --- | --- |
| `call` | `{method, input}`: runs the module. `ok` is the module's value itself; with `extension_refused` the error's `message` is the extension's own text |
| `open` | `{url}`: opens a new tab without `opener`. Only `http`, `https` or a path of the panel that begins with one `/`, but no file of an extension |
| `resize` | `{height}`: up to 160 px for `console.below`, free for pages |
| `toast` | `{text}`: shown as text, with the extension's name |

The panel sends `{event: "theme", theme, tokens}` when the theme changes, with `tokens` keyed in the same way. It never passes on a cookie, a token or the
address of its API. A frame that is not ready within 10 seconds gives way to a short notice.

## Requests

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `GET /admin/extensions` | admins | `200` `{safe_mode, installed: Extension[], bundled: Bundled[]}` | |
| `POST /admin/extensions/inspect` | admins | `200` `Inspection`, for the zip in the body | `422` on `package` |
| `POST /admin/extensions/bundled/{id}/inspect` | admins | the same, for one that ships with the panel | `404` |
| `POST /admin/extensions` | admins | `201` `Extension`; body `{inspection, grants}` | `409 grants_changed`, `404` once expired |
| `PATCH /admin/extensions/{id}` | admins | `200` `Extension`; `{enabled?, settings?}` | `422` |
| `DELETE /admin/extensions/{id}` | admins | `204`; its storage goes too | |
| `GET /servers/{id}/extensions` | who sees the server | `200` `{items: Slot[], actions: Action[]}` | |
| `POST /servers/{id}/extensions/{ext}/call` | the same | `200` `{result}`; `{method, input}` | below |
| `POST /admin/extensions/{ext}/call` | admins | the same, without a server | below |
| `GET /extensions` | anyone signed in | `200` `{items: Slot[]}`: the `person.page` slots of those that are on; none in safe mode | |
| `POST /extensions/{ext}/call` | the same | `200` `{result}`, without a server; only for an extension with a `person.page` | below |

- An `Inspection` is `{id, manifest, hash, replaces, new_grants}` and is kept for 15 minutes. The panel holds the last 4. `replaces` is the version
  installed now. `grants` in the body must equal those of the manifest: that is the approval. An update keeps storage and
  settings.
- An `Extension` is `{id, name, version, description, author, licence, grants, slots, actions, enabled, last_error,
  failed_at, settings, setting_fields, hash, installed_at}`. A `Bundled` is `{id, name, version, description, installed_version}`.
- A `Slot` is `{extension, name, slot, title, page}` with `page` as the whole path. It lists only what is enabled, and only
  tabs whose permission the caller has. An `Action` is `{value, extension_name, title}`, with the value for a schedule.
- Errors of a call: `404` when there is no such extension or it is off, `422 extension_refused` with the extension's own
  text, `502 extension_failed` when it crashed, `429`.
- API keys get `403` on installing, changing and removing.

## When one fails

- A trap, too much time or memory, or an answer that is not JSON counts as a failure. The caller gets
  `502 extension_failed`, and nothing else notices.
- The third failure within 10 minutes switches the extension off, with `last_error`. One that cannot be loaded at all is
  switched off at once. An admin turns it on again.
- `KUROGANE_SAFE_MODE=true` starts the panel with none: nothing is loaded, `GET /servers/{id}/extensions` is empty and
  calls are `404`. The Extensions page still lists them, says so, and can switch off or remove one.

## Events and scheduled actions

- `server.state` `{from, to}`, `server.crashed` `{exit_code, out_of_memory}`, `backup.finished` `{name, ok}` and
  `console.phrase`, described above, which is not listed under `events`. They are
  handed over at most once, in order for each server, and up to 100 wait for each extension; more are dropped and logged.
- An action is a step of a schedule: kind `extension`, value `{extension id}/{action id}`. A step whose extension is gone or
  off fails that run with a clear reason.

## Recorded

In category `admin`: `extension.install`, `extension.update`, `extension.enable`, `extension.disable`, `extension.settings`
and `extension.remove`, with the target of kind `extension`, and `details.version` and `details.grants` for the first two.
Being switched off by a failure is recorded as done by the system, with `details.reason`. All of them have
`details.extension`, the ID; `extension.settings` names the changed settings, never their values.
