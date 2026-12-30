# Players, worlds, config, crashes and logs

Tools that read and change what a game keeps in its files. Sign-in and errors are in [`auth.md`](auth.md); the rules for paths,
busy servers and nodes that are away are those of [`files.md`](files.md). All are under `/api/v1/servers/{id}`.

A tool answers `409 conflict` when the server's template lacks the capability it needs: `minecraft-java` for players, worlds, crashes and the icon.
Config and logs need none. Files of a game are untrusted: each reader has limits on size, depth and count, and one bad file is left out, never an error for the rest.

## Players

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /players` | `files.read` | `200` `Players` | |
| `GET /players/{uuid}` | `files.read` | `200` `PlayerDetails` | `404` |
| `POST /players/actions` | `console.write` | `204`; body `{action, player, reason?, to?}` | `409 conflict`, `422` |
| `PATCH /players/whitelist` | `console.write` | `204`; body `{enabled}` | `409 conflict` |

- `Players` has `items`, `online` (null when it cannot be told), `max`, `whitelist_enabled`, `whitelist`, `operators` and `bans`. Each item has `uuid`, `name`, `online`, `operator`, `whitelisted`,
  `last_seen`, `saved_at`, `health`, `max_health`, `food`, `position`, `dimension`, `mode`, `level`, `playtime_seconds` and `deaths`. The latest 200 by `last_seen`.
- Player data is what the game last saved, so `saved_at` is shown with it. Nothing is asked of the running game.
- `PlayerDetails` adds `inventory`, `armor`, `offhand` and `ender_chest`: `{slot, item, count}` each.
- **Who is online** comes from `logs/latest.log`: the latest start, list or join and leave lines. Only the server's own lines count, never chat that looks like one.
- Names are `[A-Za-z0-9_]{1,16}`, with one leading `.` or `*` for players that Floodgate lets in from Bedrock. Anything else is a `422` on `player`.
- `action` is `kick`, `ban`, `unban`, `op`, `deop`, `whitelist`, `unwhitelist`, `message` or `teleport`. `reason` (also the text of a message) is one line of up to 200 characters without control
  characters. `to` is another player or `{x, y, z}`.
- On a running server each is one console command. On one that is off, `op`, `deop`, `ban`, `unban` and the whitelist ones change the game's own JSON files instead, only for a player whose
  UUID is known from `usercache.json` or the files themselves: `422` otherwise. The others are `409 conflict` then.
- Old and new layouts of worlds, item formats and dimensions are read, back to 1.8.

## Worlds

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /worlds` | `files.read` | `200` list of `World` | |
| `POST /worlds/reset` | `files.write` | `204`; body `{path, dimension?, name}` | `409 conflict`, `422` |
| `POST /worlds/import` | `files.write` | `202` `{job}`; body `{path, name}` | `409 conflict`, `409 file_exists`, `422` |
| `POST /worlds/use` | `files.write` | `204`; body `{name}` | `409 conflict`, `422` |

- A world is a directory at the top that holds `level.dat`. `World` has `path`, `name`, `current`, `size_bytes`, `saved_at`, `version` (as `level.dat` has it) and `dimensions`: `{id, name, path, size_bytes}`, for the
  layouts of Vanilla, Paper and newer versions alike. Where Paper keeps `world_nether` and `world_the_end` beside a world, they are its dimensions.
- Backing up and downloading use the archives of `files.md`.
- Resetting takes the server to be off, and `name` to be the world's. It moves the world or dimension into the trash. The path has to be one that `GET /worlds` lists: nothing else is ever removed.
- Importing unpacks an archive that was uploaded. The one directory in it with a `level.dat` becomes the world `name`; none or several is a failed job that says so.
- Using one sets `level-name`, which needs the server off.

## Config

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /config` | `files.read` | `200` list of `ConfigFile` | |
| `GET /config/file?path=` | `files.read` | `200` `ConfigForm`, with `ETag` | `409 conflict` when it cannot be shown as a form, `422` |
| `PATCH /config/file?path=` | `files.write` | `200` `ConfigForm`; `If-Match`, body `{changes: [{key, value}]}` | `409 file_changed`, `422` |

- Files end in `.yml`, `.yaml`, `.toml`, `.ini`, `.cfg`, `.conf`, `.json` or `.properties`, have at most 512 KiB, and are at the top or up to three deep in `config`, `plugins`, `defaultconfigs`, `world/serverconfig` and `Pal/Saved/Config`. At most 200.
- A `ConfigForm` has `format` and `entries`: `{key, label, section, comment, kind, value, options, help}`. `key` is a list of the parts from the top, so that a part may hold a dot. `kind` is `text`, `number`, `boolean`, `choice` or `list`; lists of plain values are edited
  as a whole. `label`, `options` and `help` are there for the settings of `server.properties` and Palworld that the panel knows. What cannot be edited as a form, such as anchors or multi-line text, is listed as `fixed`.
- **A change touches only the values it names.** Every other byte stays: comments, also at the end of a changed line, order, indents, quotes, line ends and a missing newline at the end. A value keeps its quotes and
  spelling (`yes`, `True`), and gets quotes only where it would otherwise mean something else. The result is parsed again and compared before it is written; if anything but the named values differs, nothing is written and it is a `409`.
- Palworld's `OptionSettings=(…)` is shown as its members, tuples as text. An empty `PalWorldSettings.ini` is shown with the values of `DefaultPalWorldSettings.ini`.
- A key that is twice in a file, is not there or is `fixed` is a `422` on `changes`. A value that the panel sets from the template at each start (`config_files`) is marked `managed` and cannot be changed here.
- Games such as Palworld write their settings when they stop, so for those a change needs the server off: `409 conflict`.

## Crashes and logs

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /crashes` | `files.read` | `200`, the latest 50 `{path, at, size_bytes, description}` | |
| `GET /crashes/report?path=` | `files.read` | `200` `CrashReport` | `404`, `422` |
| `GET /logs` | `files.read` | `200`, the latest 50 `{path, at, size_bytes}` | |
| `POST /logs/share` | `files.read` | `200` `{url, hidden}`; body `{path}` | `404`, `422`, `429`, `503 unavailable` |

- `CrashReport` has `description`, `at`, `exception`, `stack`, `suspects` (each `{name, mod_id, file, why}`) and `text`. Suspects come from the report's own list, mod names in stack frames (`TRANSFORMER/id@version`, mixins) and packages that belong to
  one jar in `mods` or `plugins`; Minecraft, Java and loaders never are. They are called likely, not certain. `crash-reports/*.txt` and `hs_err_pid*.log`, up to 2 MiB.
- Sharing sends the log to `https://api.mclo.gs/1/log`, up to 10 MiB, where anyone with the address can read it for 90 days. Before that the panel replaces public and private IPv4 and IPv6 addresses, home directories, access and session tokens, email addresses, and the values
  of the server's own hidden variables and database passwords. `hidden` says how many. `.log`, `.log.gz` and crash reports; 10 in an hour for each person. Recorded in area `files` as `log.share`, `details.path`.

## Icon

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /icon` | `files.read` | `200`, the PNG | `404` |
| `PUT /icon`, `DELETE /icon` | `files.write` | `204` | `413`, `422` |

The body is a PNG of exactly 64 by 64 pixels and at most 256 KiB, which the panel reads and writes anew as `server-icon.png`. The browser crops and scales. It shows after a restart.

## Recorded

In area `console`: `player.<action>` with `details.player`. In area `files`: `world.reset`, `world.import`, `world.use` (`details.name`), `config.update` (`details.path`, `details.keys`, never values), `icon.update`, `icon.remove`.
