# Shirogane, the command line client

`shirogane` does everyday and scripted work on a Kurogane panel from a terminal. It uses the public
API with an API key, so it can do what that key can do and no more.

## Install

Release builds are on the [GitHub releases page](https://github.com/sinnafuls/kurogane/releases).
Download the one for your system and put it on your `PATH`.

To build it yourself you need Rust 1.94 or newer:

```sh
cargo install --locked --git https://github.com/sinnafuls/kurogane shirogane
```

## Sign in

Make an API key in the panel, under your account. Give it only the permissions that you need:

| To | The key needs |
| --- | --- |
| list and show servers | no permission |
| start, stop, restart, kill | `power.start`, `power.stop`, `power.restart`, `power.kill` |
| read the console, send commands | `console.read`, `console.write` |
| list, make, download, restore backups | `backups.read`, `backups.create`, `backups.download`, `backups.restore` |
| import eggs | an admin key |

`backups.create`, `backups.download` and `backups.restore` also need `backups.read`, because the
command looks backups up first. Then:

```sh
shirogane login
```

It asks for the panel's address and the key, without showing the key, checks them and stores them in
`~/.config/shirogane/config.json` (`%APPDATA%\shirogane\config.json` on Windows). On Linux and macOS
only you can read the file. A key is never accepted as an argument, because other people on the
machine could see it. To read it from standard input:

```sh
shirogane login --url https://panel.example.com --key-stdin < key.txt
```

The environment variables `SHIROGANE_URL` and `SHIROGANE_KEY` win over the file. If `SHIROGANE_URL`
names another panel than the file, set `SHIROGANE_KEY` too: the stored key is only sent to the panel
it was stored for.

The address must use `https://`. `http://` is accepted only for `localhost`, `127.0.0.1` and `::1`.
Redirects are not followed, so give the panel's real address.

`shirogane logout` removes the file. The key keeps working until you revoke it in the panel.

## Commands

Where a command takes `<server>`, give the server's ID or its exact name. If two servers have the
same name, the command lists them with their IDs and does nothing.

### List and show servers

```sh
shirogane servers
shirogane server survival
```

### Power

```sh
shirogane power survival start
shirogane power survival restart --wait
shirogane power survival stop --wait --timeout 120
```

The action is `start`, `stop`, `restart` or `kill`. Without `--wait` the command ends as soon as the
server's machine has accepted it. With `--wait` it ends when the server is running or off, and fails
if it crashes instead or after `--timeout` seconds (300 unless you say otherwise).

### Console

```sh
shirogane console survival
shirogane console survival --no-follow
shirogane send survival "say Restarting in five minutes"
```

`console` prints the recent lines and then what follows. Each line that you type is sent to the server
as a command. Press Ctrl+C to leave. It connects again by itself if the connection is lost, and ends
if the key or your access is withdrawn. `--no-follow` prints the recent lines and ends.

`send` sends one command, given as one argument, and fails if the server does not take it.

Colours are kept in a terminal. They are removed when the output goes elsewhere or `NO_COLOR` is set.
Everything else that could control your terminal is always removed.

### Backups

```sh
shirogane backup list survival
shirogane backup create survival --name "before the update" --wait
shirogane backup download survival "before the update" --output survival.tar.gz
shirogane backup restore survival "before the update"
```

`<backup>` is the backup's ID or exact name. Without `--name` a backup is named after the date and time
in UTC. `--wait` follows it until it is made, for at most `--timeout` seconds (3600 unless you say
otherwise).

`download` writes to a temporary file first and keeps the result only if its SHA-256 is the backup's.
Without `--output` the file is named after the backup. It never replaces a file.

`restore` replaces all the server's files with those of the backup, so the server must be off. It asks
you to type the server's name; `--yes` skips the question. It ends once the restore has started.

### Import an egg

```sh
shirogane egg import egg-paper.json --dry-run
shirogane egg import egg-paper.json
```

The command shows what the panel's importer made of the egg: what was converted, what you should look
at and what was dropped. Then it creates the template. `--dry-run` shows the report and creates
nothing. Use `-` to read the egg from standard input. A template is never created with an install
script that runs as root; add that in the panel if the report calls for it.

## Scripting

`--json` prints JSON on standard output. Messages always go to standard error.

| Command | JSON |
| --- | --- |
| `servers` | a list of servers, as the API gives them |
| `server`, `power --wait` | one server |
| `console` | one line of JSON for each console line: `seq`, `at`, `source`, `text` |
| `backup list` | a list of backups |
| `backup create` | the backup |
| `backup download` | `path`, `size_bytes`, `sha256` |
| `backup restore` | the job |
| `egg import` | the importer's answer and `template`, which is null with `--dry-run` |

The shapes are in [`api/openapi.json`](api/openapi.json). `text` in console lines is the server's own
output and may hold control characters, written as JSON escapes.

| Exit code | Meaning |
| --- | --- |
| `0` | It worked. |
| `1` | It failed. |
| `2` | The command line was not understood. |

```sh
export SHIROGANE_URL=https://panel.example.com SHIROGANE_KEY="$(cat /run/secrets/shirogane)"

shirogane send survival "say Backing up"
shirogane backup create survival --wait
shirogane servers --json | jq -r '.[] | select(.status.state == "crashed") | .id'
```
