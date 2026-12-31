# Rust wipes

The module names a wipe and nothing else. The panel makes the list of files from the patterns in
`extension.json`, which an admin approves, and does the work ([`docs/api/rust.md`](../../docs/api/rust.md)).

## Where each pattern comes from

Facepunch publishes no list of these files, so they come from these (read on 2026-12-31):

- **LinuxGSM**: [`command_wipe.sh`](https://github.com/GameServerManagers/LinuxGSM/blob/master/lgsm/modules/command_wipe.sh).
  A map wipe deletes `*.map` and `*.sav*`; a full wipe also every `*.db` but `player.tokens.db`, the Rust+ pairings.
- **wikily**: [dedicated server guide](https://wikily.gg/rust/guides/dedicated-server), which lists the files of
  `server/<identity>/` as seen on its own server.
- **LOW.MS**: [how to wipe a Rust server](https://low.ms/knowledgebase/how-to-wipe-a-rust-server).

| Pattern under `server/*/` | What it is | Source | Wipes |
| --- | --- | --- | --- |
| `*.map` | The generated map | LinuxGSM, wikily | all |
| `*.sav` | The world: buildings, items | LinuxGSM, wikily | all |
| `*.sav.*` | Older saves, `.sav.1` and `.sav.2` | LinuxGSM (`*.sav*`), wikily, LOW.MS | all |
| `*.navmesh` | AI paths built from the map | wikily, LOW.MS | all |
| `*_occlusion_*.dat` | Visibility data built from the map | wikily, LOW.MS | all |
| `player.blueprints*.db` | Learned blueprints | wikily, LOW.MS | blueprints, full |
| `player.deaths*.db` | Player records | wikily, LinuxGSM (`*.db`) | full |
| `player.identities*.db` | Player records | wikily, LinuxGSM (`*.db`) | full |
| `player.states*.db` | Player records | wikily, LinuxGSM (`*.db`) | full |
| `relationship*.db` | Player relationships | wikily, LinuxGSM (`*.db`) | full |
| `clans*.db` | Clans | wikily, LinuxGSM (`*.db`) | full |
| `sv.files*.db` | Images on signs | wikily, LinuxGSM (`*.db`) | full |
| the same names with `.db-*` | SQLite's `-wal` beside each database | wikily, LOW.MS; `-shm` and `-journal` are **inferred** from SQLite | as the database |

## What is left alone, and why

- `cfg/`, `oxide/` and `carbon/`: no source says that a wipe of the game's own files has to take them. Plugins keep
  their data in `oxide/data` or `carbon/data` (LOW.MS); which of it to clear depends on the plugins.
- `player.tokens.db` (Rust+ pairings, LinuxGSM keeps it) and `companion.id` (the server's Rust+ identity, wikily and
  LOW.MS say never to delete it).
- Any other database. The full wipe names the ones it removes instead of `*.db`, so a file that is not known here stays.
- In a map wipe every database. LOW.MS also clears `sv.files`, `player.states`, `relationship` and `clans` then;
  LinuxGSM does not, and a map wipe here removes the less of the two.

`server/*/` covers every identity under `server/`, whatever `server.identity` is set to. A folder that is a link is not
followed, so nothing is found through it.
