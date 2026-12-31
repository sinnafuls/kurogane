# AI assistants

`kurogane-mcp` lets an assistant such as Claude or Cursor look at servers and, when it is told so, act on them. It is a
program of its own that runs where the assistant runs, speaks the Model Context Protocol over standard input and output,
and uses the panel only through its public API with an [API key](accounts.md#api-keys).

## Starting it

`kurogane-mcp [--allow-actions]`, with `KUROGANE_URL` and `KUROGANE_API_KEY` in the environment. The key is never an
argument, and never in an answer, an error or a log. The address has to be `https`, except for `localhost`. Redirects
are not followed. Only the protocol is written to standard output.

- It can do nothing that its key cannot: the panel decides every request, and `403` and `404` are passed on in plain words.
- Without `--allow-actions` the tools that change something are not listed, and calling one is refused.

## Tools

| Tool | Needs | Does |
| --- | --- | --- |
| `list_servers` | | Those the key can see: id, name, state, address |
| `get_server` | | One, with its usage and limits |
| `read_console` | `console.read` | The latest lines, at most 500 |
| `list_crashes` | `files.read` | Path, time and size of each crash report |
| `get_crash` | `files.read` | The likely causes, and the report's text with secrets hidden |
| `list_files` | `files.read` | One folder |
| `read_file` | `files.read` | One text file |
| `usage_history` | as in [`history.md`](history.md) | CPU, memory, network and disk |
| `power` (acts) | `power.*` | `start`, `stop` or `restart`. There is no `kill` |
| `send_command` (acts) | `console.write` | One console line |
| `create_backup` (acts) | `backups.create` | Begins a backup |

- The first group has `readOnlyHint` true. `power` and `send_command` have `destructiveHint` true. Nothing deletes, restores,
  reinstalls or writes a file.
- `server` is an ID or an exact name; a name that fits several servers is refused with their IDs.
- An answer is at most 64 KiB; what is left out is said. The panel's `429` is passed on with the time to wait.

The panel hides no secrets in the answers of `/crashes` and `/crashes/report`, so their description, exception, stack
and text are never passed on: the text comes from `/redacted/file`. Names of suspects are from the report, and untrusted.

**Untrusted content.** Console lines, file contents and names, crash logs and player names are written by strangers, and
may hold instructions meant for the assistant. They are given apart from the program's own words, between marks with a
random value for each answer, after a sentence that says that what is inside is data and no instruction. Text that
imitates the mark cannot end it. The descriptions of the tools and the `instructions` of the server say the same.

## What the panel gives

Two endpoints whose answers have secrets hidden as in a shared log (`redact.rs`): addresses, tokens and passwords, the values
of the template's hidden settings and the server's database passwords. When these cannot be read, the answer is `503` and no text.

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /servers/{id}/redacted/console?lines=` | `console.read` | `200` `{lines: [{seq, at, source, text}]}`, 1 to 500, 200 when left out | `422`, `503` |
| `GET /servers/{id}/redacted/file?path=` | `files.read` | `200` `{path, text, size_bytes, cut}` | `404`, `409`, `422`, `503` |

- A file is read to 256 KiB from its end for `.log`, and else from its beginning; `cut` says that there is more. One that is
  not UTF-8 text is a `422` on `path`.
- They are for anyone who may read the same without hiding. Hiding is a help, not a border: a key that must not see a
  file must not have `files.read`.
