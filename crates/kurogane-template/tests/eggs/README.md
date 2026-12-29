# Community eggs used as fixtures

Unchanged copies of eggs from the [pelican-eggs](https://github.com/pelican-eggs) repositories, under
the MIT licence. Each repository's licence text is in `LICENSE-<repository>`.

All but `paper.json` are also built into the panel as its template catalogue (`src/catalogue.rs`), so
a change here changes what admins add.

| File | Repository | Path | Commit |
| --- | --- | --- | --- |
| `vanilla.json` | `minecraft` | `java/vanilla/pterodactyl-egg-vanilla-minecraft.json` | `47a5176e3cd6c32655142135ed4e234d2a36a1fc` |
| `paper.json` | `minecraft` | `java/paper/pterodactyl-egg-paper.json` | `47a5176e3cd6c32655142135ed4e234d2a36a1fc` |
| `bungeecord.json` | `minecraft` | `proxy/java/bungeecord/pterodactyl-egg-bungeecord.json` | `47a5176e3cd6c32655142135ed4e234d2a36a1fc` |
| `nanolimbo.json` | `minecraft` | `java/nanolimbo/egg-pterodactyl-nano-limbo.json` | `47a5176e3cd6c32655142135ed4e234d2a36a1fc` |
| `mindustry.json` | `games-standalone` | `mindustry/egg-pterodactyl-mindustry.json` | `a1f775ac331787b7ad981086e5aa6fdc3f820806` |
| `necesse.json` | `games-steamcmd` | `necesse/egg-pterodactyl-necesse.json` | `3cb272c0037b1f8b0ac38998998719a155e500fa` |
| `valheim.json` | `games-steamcmd` | `valheim/valheim_vanilla/egg-pterodactyl-valheim.json` | `3cb272c0037b1f8b0ac38998998719a155e500fa` |
| `terraria.json` | `games-standalone` | `terraria/vanilla/egg-pterodactyl-terraria-vanilla.json` | `a1f775ac331787b7ad981086e5aa6fdc3f820806` |
| `teeworlds.json` | `games-standalone` | `teeworlds/egg-pterodactyl-teeworlds.json` | `a1f775ac331787b7ad981086e5aa6fdc3f820806` |
| `openmp.json` | `games-standalone` | `gta/openmp/egg-pterodactyl-open-m-p.json` | `a1f775ac331787b7ad981086e5aa6fdc3f820806` |

`<name>.report.txt` is the report that importing the egg has to give. After a change to the importer
that is meant to change reports, renew them and read the difference:

```sh
UPDATE_REPORTS=1 cargo test -p kurogane-template --test eggs
```
