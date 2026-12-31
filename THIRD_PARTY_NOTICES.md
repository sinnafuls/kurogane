# Third-party notices

Code in this repository that was copied or adapted from other projects. Dependencies installed
by Cargo and pnpm carry their own licences and are not listed here. The build writes the licences
of the packages in the web app to `licenses.txt`, which the panel serves at `/licenses.txt`.
`tools/rust-licenses.sh` writes those of the Rust code compiled into the panel, the daemon, the
command line client and the bundled extensions; written into `web/build` before the panel is compiled, it is served at
`/rust-licenses.txt`.

## Pelican Panel

Which console lines mean a full disk or an EULA not accepted, in
`extensions/console-doctor/rules.json`, follows `SteamDiskSpaceSchema.php` and
`MinecraftEulaSchema.php` in `app/Extensions/Features/Schemas`. No code is copied.
<https://github.com/pelican-dev/panel>, AGPL-3.0, the licence of this repository.

## pelican-eggs

The eggs in `crates/kurogane-template/tests/eggs`, unchanged copies from the repositories
`minecraft`, `games-standalone` and `games-steamcmd`; the folder's `README.md` lists each file's path
and commit. The panel builds them in, all but `paper.json`, as its template catalogue.
<https://github.com/pelican-eggs>

    MIT License

    Copyright (c) 2018 Michael Parker <parker@parkervcp.com> and Contributors (minecraft)
    Copyright (c) 2024 Michael Parker <parker@parkervcp.com> and Contributors (games-standalone,
    games-steamcmd)

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

## shadcn-svelte

Used in `web/src/lib/components/ui` and `web/src/lib/utils.ts`, restyled for Kurogane.
<https://github.com/huntabyte/shadcn-svelte>

    MIT License

    Copyright (c) 2023 Hunter Johnston <https://github.com/huntabyte>
    Copyright (c) 2023 CokaKoala <https://github.com/adriangonz97>
    Copyright (c) 2023 shadcn

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

## MurmurHash2

`crates/akagane/src/files/look.rs` implements Austin Appleby's MurmurHash2, which CurseForge
names files by. Its author placed it in the public domain.
<https://github.com/aappleby/smhasher>

## Test fixtures written by other programs

Settings files in `crates/kurogane/src/game/testdata/config`, with the comments their programs put
in them. Tests read them; no build includes them.

| File | Program | Its licence |
| --- | --- | --- |
| `paper-global.yml`, `paper-world-defaults.yml`, `spigot.yml`, `bukkit.yml` | [Paper](https://github.com/PaperMC/Paper) | GPL-3.0 |
| `lp-config.yml` | [LuckPerms](https://github.com/LuckPerms/LuckPerms) | MIT, Copyright (c) lucko and contributors |
| `forge-server.toml` | [Minecraft Forge](https://github.com/MinecraftForge/MinecraftForge) | LGPL-2.1 |
| `neoforge-server.toml`, `neoforge-common.toml`, `fml.toml` | [NeoForge](https://github.com/neoforged/NeoForge) | LGPL-2.1 |

`PalWorldSettings.ini` was written for these tests, with the names of Palworld's settings. The other files under
`testdata` are logs, crash reports and world and player data of test servers.
