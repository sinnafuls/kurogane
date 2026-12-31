# Rust, the game

Plugins from uMod for servers with the capability `rust`, and wipes. Mods and plugins in general are in
[`content.md`](content.md), changes in [`changes.md`](changes.md), extensions in [`extensions.md`](extensions.md).

## The capability

`rust` is suggested for an imported egg that installs the Steam app 258550 or starts `RustDedicated`. A template that has it
gets the plugin pages without the capability `plugins`.

## Plugins

A new source `umod`, which `provides` `plugins` and needs no key. It is off until an admin turns it on. The admin page says
that uMod has not stated whether panels may use these addresses, and that they may stop working.

- Only `https://umod.org` is asked: `/plugins/search.json?query=&page=&categories=rust` and `/plugins/<Name>.cs`. Nothing is
  followed to another host. At most 20 requests a minute for the whole panel, and always `retry-after`. The panel names
  itself in `User-Agent` as for the other sources.
- **Only good answers are kept**, for 5 minutes. A search that failed is a source in `problems`, never an empty list, and is
  asked again the next time.
- `latest_release_version_checksum` is the SHA-1 of the file. Every download is checked against it while it is streamed,
  and thrown away when it differs. Without a checksum of 40 hex digits a plugin is shown and cannot be installed.
- Only the newest version can be had, so `versions` has one. A plugin that changed between the search and the download
  fails the check; the answer then says to try again.
- `<Name>` is `A-Z`, `a-z`, `0-9` and `_`, at most 64. The file goes to `oxide/plugins/<Name>.cs`, or to `carbon/plugins/` when
  the server has Carbon: that is, when `carbon/` exists. With neither folder a plan is a `422` that says that Oxide or Carbon has to
  be installed first. With both, Carbon is taken, since it does not look into `oxide` once it has started.
- Installed plugins are the `.cs` files directly in that folder. One is known as uMod's when a file of the same name is there;
  it has an `update` when its SHA-1 differs from uMod's and its `[Info]` line has another version. One that was changed by hand is
  never replaced without the plan saying so.
- Oxide and Carbon load a plugin as soon as its file changes, so `needs_restart` is false. Turning one off adds `.disabled` as elsewhere.
  An update is a change with a backup but without stopping the server.
- uMod has no address for one plugin, so an installed one is looked up by searching for the title of its `[Info]` line and its name.
  Only the first page of each search is read. A lookup that could not be made is in `problems` of `InstalledContent`
  (`[{source, problem}]`, as in a search), and `POST /content/update` with nothing else to do is then `unavailable`.
- A file that is not known to be as uMod published it has `edited: true` in `InstalledItem`, and in the `PlanItem` that would replace
  it. `POST /content/update` with `ids: null` leaves it; naming its ID replaces it. The panel remembers every checksum it saw match,
  so an old release it installed or saw is not `edited`; one that it never saw published is.
- While uMod is off, a search is `409 conflict`.
- Nothing of uMod's is offered to others from the panel: files go to the server that asked and are not kept.

## Wipes

The bundled extension `rust-wipes`: a page of the server with **Map**, **Map and blueprints** and **Everything**, and the same
three as actions for schedules. It decides nothing about files: its manifest names them, an admin approves them, and the
panel does the work.

**In the manifest**, with the new grant `wipe`: `wipes`, at most 10 of `{id, title, capability, paths}`. `paths` is 1 to 50 patterns
under the server's folder, in which `*` stands for anything within one part of a path. The first two parts may not both be `*`, and
`..`, an absolute path, a pattern that is only `*`, or an empty part is refused. The approval page lists them.

| `call` | Input | Answer |
| --- | --- | --- |
| `wipe.preview` | `wipe` | `{files: [{path, size_bytes}], digest}`, at most 1000 |
| `wipe.run` | `wipe`, `digest` | the ID of the change |

- The person needs `files.write`, `backups.create`, `power.stop` and `power.start`; `wipe.preview` needs `files.read`. A schedule takes
  all of these from whoever saves it. The server has to have the wipe's `capability`.
- A person's `wipe.run` needs the `digest` of the preview they saw, over the paths. If the files are others by then it is
  `conflict`, and the page shows the new list. An action of a schedule sends null.
- It is a change of kind `wipe`: it stops the server, makes a backup, removes the files, and starts the server if it was on.
  **The backup is always made**, whatever Integrations says; if it fails or is not complete, nothing is removed. It can be
  rolled back like any change. The files removed are in the change's `notes`: the first 50 and how many more.
- The list is made again once the server has stopped, before the backup, and **that list is removed**, also when it is not the
  one that was confirmed: a game writes its save as it stops, and a wipe that left it would bring the world back. Each file in it
  is one the approved patterns name and is in the backup. The notes say how many appeared since the wipe was asked for.
  A list that cannot be made, or has more than 1000 files, fails the change and nothing is removed. Links are not followed, and what a pattern names outside the server's
  folder does not exist for it. Nothing matching is a change that says so and removes nothing.
- Recorded in area `settings` as `wipe.run` with `details.name`, `details.files` and `details.extension`.
