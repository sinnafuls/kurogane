# Mods, plugins and modpacks

From Modrinth, CurseForge, FTB and Hangar, and for the game Rust from uMod ([`rust.md`](rust.md)). Sign-in and errors are in [`auth.md`](auth.md); how an update or a pack is
installed and undone is in [`changes.md`](changes.md).

## Sources, for admins

`404` for others.

| Request | Success | Errors |
| --- | --- | --- |
| `GET /admin/integrations` | `200` `{sources, templates, members_may_install, backup_first}` | |
| `PATCH /admin/integrations` | the same; body `{templates?, members_may_install?, backup_first?}` | `422` |
| `PATCH /admin/integrations/{source}` | `200` `Source`; body `{enabled?, key?}` | `422`, `429` |
| `POST /admin/integrations/{source}/test` | `200` `Source` with the new result | `429` |

- `source` is `modrinth`, `curseforge`, `ftb`, `hangar` or `umod`. A `Source` has `source`, `enabled`, `provides` (`mods`, `plugins`,
  `modpacks`), `needs_key`, `last_four`, `tested_at` and `problem`. All but CurseForge are on at first; CurseForge cannot be on without a key.
- `key` is for CurseForge and FTB, `null` removes it, and storing one tests it. A key that the source refuses is stored
  with its `problem`, so that the page can show it. Keys are encrypted and never sent back.
- `templates` is null for every Minecraft template, also later ones, or a list of template IDs. Every version of those counts.
- `members_may_install` false means admins only. Otherwise it takes the permission `mods.install`, which owners have.
- When a source refuses the key later on, its `problem` is set, searches name the source in `problems`, and the other
  sources go on working.
- **Keys** go only to the source's own API and download hosts over `https`, from the panel. Every file is streamed
  through the panel to the node. No key, and no address that holds one, reaches a node, log, answer or container.
- CurseForge's terms forbid storing its data: its answers are kept in memory for 5 minutes at most. Of a change that waits
  for files, only the project and file IDs and whether each has come are stored.
- The panel names itself in `User-Agent` with the address of its source code, and keeps to each source's limits: 300 a
  minute for Modrinth, 20 in 5 seconds for Hangar, and always `retry-after`.

## A server's mods or plugins

Under `/api/v1/servers/{id}`. Reading takes `files.read`, and everything that changes something `mods.install`. `409 conflict`
when the template has neither capability `mods` nor `plugins`, or is not one the admin chose.

Until the panel detects the server's software, search and versions read the loader from the template's name and the version
from the variable `MINECRAFT_VERSION`, and take `?loader=` and `?version=` for what these do not say (`422` when neither does).

| Request | Success | Errors |
| --- | --- | --- |
| `GET /content/search?q=&page=` | `200` `{items, problems, more}` | `422`, `429` |
| `GET /content/projects/{source}/{project}/versions` | `200` list of `ContentVersion` that fit | `404`, `503` |
| `GET /content` | `200` `{kind, loader, version, items}` | `503` |
| `POST /content/plan` | `200` `Plan`; body `{items: [{source, project_id, version_id?}]}`, 1 to 20 | `422`, `503` |
| `POST /content/install` | `202` `Change`, or `200` list of `InstalledItem`; the same body | `409 conflict`, `422`, `503` |
| `POST /content/update` | `202` `Change`; body `{ids}`, or `{ids: null}` for all | `409 conflict`, `503` |
| `PATCH /content/{item}` | `200` `InstalledItem`; body `{enabled?, pinned?}` | `409 conflict` |
| `DELETE /content/{item}` | `204` | `409 conflict` |

- Searches ask every enabled source at once for what fits the server's loader and Minecraft version, 20 of each. An item has
  `source`, `project_id`, `title`, `summary`, `author`, `downloads`, `icon_url`, `page_url`, `side` and `also`: the same project in another source, which
  is merged only when a file of it has the same hash there. A source that fails is in `problems`, not an error. Icons are
  loaded by the panel, so that browsers talk to no other site: `GET /content/icon?url=`, only from the sources' own hosts, only images, at most 1 MiB.
- `loader` and `version` come from the settings, as in `Software`. Where they are unknown the caller has to give `?loader=` and `?version=`.
- `InstalledItem` has `id`, `path`, `enabled`, `pinned`, `size_bytes`, `source`, `project_id`, `version_id`, `title`, `version`, `side`,
  `update` (a newer `ContentVersion`, or null), `conflicts` and `from_pack`.
- **Files put there by hand** are listed too. The node hashes every jar in `mods` or `plugins`; Modrinth is asked by SHA-512,
  Hangar by SHA-256 and CurseForge by fingerprint. What no source knows has the file's name as its title and no source.
  Hashes are kept with size and time, so that only new files are read.
- **Plan.** Everything that would be installed: required dependencies, to any depth up to 50, those that are missing
  only; `conflicts` with what is there; and `client_only`, what does nothing on a server. A dependency no source can give is a `422`.
- **Installing** something new needs no restart and no backup: files are put in place and `needs_restart` says that the server
  has to restart. Replacing what is there is an update, and that is a change, with a backup.
- A disabled file has `.disabled` after its name. A pinned one is left out of updates.
- **Every file** is checked against the hash its source publishes, as it is streamed, and is thrown away if it differs. It is
  accepted only from: `cdn.modrinth.com`; `edge.forgecdn.net`, `mediafilez.forgecdn.net`; `*.feed-the-beast.com`; `hangarcdn.papermc.io`.
  A `.mrpack` may name only `cdn.modrinth.com`, `github.com`, `raw.githubusercontent.com`, `gitlab.com` and the hosts these redirect to,
  and an FTB list those and `*.feed-the-beast.com` and `hangarcdn.papermc.io`: never CurseForge's hosts. Each redirect is held to the same list.
  A hash that a source publishes is taken only with the length and hex digits of its kind. A Hangar version that leads to another site is shown with its link and cannot be installed. File names are taken as one part of a path, and anything else is refused.

## Modpacks

| Request | Success | Errors |
| --- | --- | --- |
| `GET /modpacks/search?q=&source=&page=` | `200`, as above | |
| `GET /modpacks/{source}/{project}` | `200` `Pack`: `versions`, and for the newest or `?version=` its details | `404`, `503` |
| `POST /modpacks` | `202` `Change`; body `{source, project_id, version_id, new_world, accept_eula}` | `409 conflict`, `422`, `503` |
| `POST /modpacks/upload` | the same; body `{path, new_world, accept_eula}`, a `.mrpack` or CurseForge `.zip` in the server's files | the same |
| `GET /modpacks/current` | `200` the pack that is installed, or null, with `update` and `changed_files` | |

They need the capability `minecraft-java`. Details are `minecraft`, `loader`, `loader_version`, `java`, `memory_bytes` (what the pack asks for,
or null) and `memory_too_low`.

- Installing is a change of kind `modpack`: the loader is installed as in `changes.md`, the old `mods` and `plugins` are removed, and the pack's files are
  put in place. Everything is started at the end.
- **What is installed.** For CurseForge the author's server pack, if there is one, and otherwise the files of the manifest and then its `overrides`. For Modrinth the
  files without `env.server: unsupported`, then `overrides`, then `server-overrides`. For FTB the files not marked `clientonly`. A file whose side is not given is looked up at its source.
  Start scripts and loaders in a server pack are not used.
- **FTB files on CurseForge's hosts** are asked of CurseForge by the project and file IDs that the list gives, and are downloaded or waited
  for as **Blocked files** says. The change fails with the reason when CurseForge is off or has no key, when the list gives no IDs, or when
  CurseForge does not have that file with that SHA-1.
- Archives and file lists are not trusted: the same path rules, 100,000 entries, the server's disk limit, and at most 8 GiB of
  unpacked files whatever that limit is.
- `new_world` moves the old worlds into the trash. Keeping one between different packs can break it, which the page says.
- **Updating** the same pack removes the files of the old version that are not in the new one, keeps worlds and player data, and replaces the pack's config files. Those
  that were changed since the pack was installed are listed in `changed_files` beforehand; their old content is in the backup.
- **Blocked files.** Where a CurseForge author does not allow third-party downloads, nothing is worked around. `allowModDistribution: false` decides
  that, also when CurseForge gives a download address all the same, as it does; so does a missing address. The change stays in `waiting_for_files`, before anything
  was touched, with `blocked`: `{name, page_url, received}` each. People download those, upload them with `PUT /changes/{change}/files?name=`, and the pack goes on by itself when all are there. A
  file with another hash is a `422`. One upload of each file is taken at a time (`409 conflict` for a second one), and one that sends nothing
  for 60 seconds is given up. Names, addresses, hashes and sizes are asked of CurseForge when they are needed: while it cannot be reached, a
  file is shown as `CurseForge file <file ID>` with the address of its project, and uploads are refused (`503`). It waits for 7 days, also through a restart of the panel.

## Palworld

For the capability `palworld`, with CurseForge's game 85196. The same endpoints, with these differences:

- `.pak` files (with their `.ucas` and `.utoc`) go to `Pal/Content/Paks/~mods`, or to `LogicMods` beside it when the archive has them there. Lua mods go to
  `Pal/Binaries/Win64/ue4ss/Mods/<name>`, and only when `ue4ss` is there: otherwise the plan is a `422` that says that the server needs UE4SS.
- A mod is a folder or a set of files, each listed as one item. Lua mods are turned on and off in `mods.txt`, keeping its order and comments. `shared` and the mods that come with
  UE4SS are never listed or removed.
- Nothing is updated without a click, and updates are changes with a backup.

## Recorded

In area `settings`, target the server: `content.install`, `content.remove`, `content.update`, `content.enable`, `content.disable` (`details.names`), `modpack.install`
(`details.name`, `details.version`). In category `admin`: `integration.update` with the target of kind `integration`, and `details` of what changed, never a key.
