# Templates and startup contract

How admins make, import and change templates, and how a server's startup settings are changed.
Sign-in, origin checks, response headers and the error format are in [`auth.md`](auth.md); who may see
a server, pages and the naming of fields are in [`servers.md`](servers.md).

## Templates

All are under `/api/v1/admin`, for admins only: `404` for others.

| Request | Success | Errors |
| --- | --- | --- |
| `GET /templates` | `200`, page of `Template`, latest version of each | `422` |
| `GET /templates/{id}` | `200` `TemplateDetails`: the template and its YAML | `404` |
| `POST /templates` | `201` `TemplateDetails`; body `{yaml, source, accept_root}` | `413`, `422` |
| `PUT /templates/{id}` | `200` `TemplateDetails`, a new version; body `{yaml, accept_root}` | `404`, `409 conflict`, `413`, `422` |
| `DELETE /templates/{id}` | `204`, every version | `404`, `409 conflict`, `409 template_in_use` |
| `POST /templates/import-egg` | `200` `EggImport`; body `{egg}`; stores nothing | `413`, `422` |

**Versions.** An ID names one version, and a version never changes. `PUT` names the latest version and
adds the next one, with a new ID; naming an older one is `409 conflict`, so that two admins cannot
overwrite each other. A `PUT` that changes nothing answers with the version there is. `GET` finds older
versions too. Servers stay on the version they were made with until they are upgraded.

**Counts.** `servers` counts the servers on any version of the template, and `outdated_servers` those of
them that are not on the latest.

**Sources.** `native` came with the panel, `egg` was imported and `custom` was written by an admin.
`POST` takes `egg` or `custom`. A native template changes only with the panel: `PUT` and `DELETE` are
`409 conflict`. To change one, add its YAML as a new template.

**Sizes.** `yaml` and `egg` may each be 1 MiB of UTF-8, counted after the JSON is decoded. A longer one is
`413 payload_too_large`. The request body may be larger than that, because JSON escapes make it grow.

A startup command and each value may be 32 KiB, and all values of a server together 384 KiB. More is a
`422` on the field, or on the longest value. The bodies of `POST /servers`, `PATCH /startup` and
`POST /upgrade` may be as large as that takes with every character escaped; past that they are `413`.

**YAML.** It is a whole template: `install.script` holds the script's text, not a path. A
mistake is a `422` on `yaml`, with a message that says where. The YAML that comes back is written anew
from what was stored, so comments are lost.

**Root.** `install.root: true` runs the install script as root inside its container. It is refused with
a `422` on `accept_root` unless the body also has `accept_root: true`, which says that the admin has seen
the warning. This holds for every `POST` and `PUT`. The server itself never runs as root.

**Eggs.** `egg` is the file's text, `PTDL_v1` or `PTDL_v2`, at most 1 MiB. One that cannot be read, or
asks for a privileged install, is a `422` on `egg`. Asking means that `script_is_privileged` or
`privileged` is true, at the top of the egg or in `scripts.installation`. The answer has the YAML to pass to `POST`, after any
changes, and a report. Each item of the report has:

- `outcome`: `converted`, `review` or `dropped`
- `title` and `detail`: sentences to show
- `field`: the part of the template it is about, such as `variables.PASSWORD`, or null. For rules that
  could not be fully converted it is `variables.PASSWORD.rules`

Everything in the egg is accounted for in the report. The importer never turns `install.root` on; where
a script looks as if it needs root, the report says so under `review`. Texts from the egg are untrusted.

**Install image.** An egg that installs in `ghcr.io/parkervcp/installers:debian` or
`ghcr.io/pelican-eggs/installers:debian` gets `ghcr.io/sinnafuls/kurogane-installer` instead, which the
report says under `converted`. Other images are kept. In the new one the `install.root` item appears only
if the script installs a package that [the image](../../deploy/installer/packages.txt) does not hold,
does something else that needs root, or what it installs cannot be read, for example from a variable.
The script is read roughly, so the item is advice.

Eggs have no stop timeout, so `stop.timeout` becomes 10 minutes; a server that has not stopped by then is
killed. An egg that stops by signal and passes the game's output through another program, with a pipe or
`>(…)`, gets a `review` item: the signal can end that program first, and some games then quit without
saving. The command is not changed.

## Groups

Templates are sorted into groups, such as "Minecraft", on the templates page and when a server is made.

| Request | Success | Errors |
| --- | --- | --- |
| `GET /template-groups` | `200`, list of `{id, name, templates}` in their order | |
| `POST /template-groups` | `201` the group, placed last; body `{name}` | `409 conflict` past 50, `422` |
| `PATCH /template-groups/{id}` | `200` the group; body `{name}` | `404`, `422` |
| `PUT /template-groups/order` | `204`; body `{ids}`, every group once | `409 conflict` when they are not those there are |
| `DELETE /template-groups/{id}` | `204`; its templates stay, without a group | `404` |
| `PUT /templates/{id}/group` | `204`; body `{group_id}`, or null for none | `404`, `422` on `group_id` |

- `name` is 1 to 40 characters without control characters, and no two are the same, whatever the case: `422` on `name`.
- A group belongs to a template and not to a version of it. Moving a template makes no version and touches no server, and works
  for native ones too. A template is in one group or in none, and `Template` has `group_id`.
- The panel begins with **Minecraft**, **Source engine**, **Other games** and **Applications**. They can be renamed and deleted like any
  other, and do not come back.
- `POST /templates` takes `group_id`. When it is left out, the panel chooses once, when the template is made, among the groups it
  began with that are still there: Minecraft for the capability `minecraft-java` and the catalogue's Minecraft entries, Source
  engine for a startup command that runs `srcds`, Other games for the catalogue's other entries. Else it has none. Native
  templates and those that were there before are placed the same way, once: what an admin moved stays moved.
- Recorded: `template_group.create`, `template_group.update`, `template_group.delete`, `template_group.order`, and
  `template.group` with `details.group`.

## Startup

All are under `/api/v1/servers/{id}`.

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `GET /startup` | `startup.read` | `200` `Startup` | |
| `PATCH /startup` | `startup.write` | `200` `Startup`; body `{image, variables, command}`, each optional | `403`, `409 conflict`, `413`, `422` |
| `POST /upgrade` | admins | `200` `Startup`; body `{template_id, variables}` | `403`, `409 conflict`, `413`, `422` |

**Reading.** `variables` has each variable with its value. Hidden ones are left out for everyone but
admins, but `command` can still show their names: it is as written, with `{{NAME}}` in place of values. `latest_template_id` is null when
the server is on the latest version.

**Changing.** What the body leaves out stays as it is.

- `image` must be one that the template lists.
- `variables` holds values by key. One that breaks its rules, that the template does not have, that is
  hidden from the caller or that only admins may change is a `422` on `variables.KEY`.
- `command` also needs `startup.command`: `403` without it, whatever else the body holds, and then nothing
  is changed. Admins have it, and owners and members only when an admin grants it, because whoever sets the
  command can run anything in the server's container and read its hidden settings.
  It may use `{{NAME}}` for the template's variables and the built-in ones; anything else is a `422`.
  `null` goes back to the template's command.

Changes are stored at once, also while the node is offline, and apply when the server next starts,
restarts after a crash included. A connected node is told at once, and any other when it reconnects,
always before a start is sent. A running server is not restarted. Those
that the install script reads apply on the next reinstall. During an install, reinstall or delete they
are `409 conflict`.

**Upgrading.** An admin's API key needs `startup.write` for it, besides acting as an admin. `template_id` must
be the latest version of the server's own template, or it is a `422`.
Values are kept where the new version has the variable and its rules allow them, and otherwise become the
default; `variables` can set them. If a value is still not allowed, such as terms to accept, it is a `422`
on `variables.KEY` and nothing changes. The image is kept if the new version lists it, and otherwise
becomes its default. A command of the server's own is kept, and is a `422` on `command` if it uses a
variable that is gone. The files are not touched; the install script runs only on a reinstall.
