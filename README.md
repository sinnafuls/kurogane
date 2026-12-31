<p align="center">
  <img src="docs/assets/logo.svg" alt="" width="96">
</p>

<h1 align="center">Kurogane</h1>

<p align="center">
  <strong>A self-hosted game server panel.</strong><br>
  Rust backend, Svelte interface, and every server in its own locked-down Docker container.
</p>

<p align="center">
  <a href="https://github.com/sinnafuls/kurogane/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/sinnafuls/kurogane/ci.yml?branch=master&style=flat&colorA=222222&label=CI" alt="CI"></a>
  <img src="https://img.shields.io/badge/status-early%20release-d98a5b?style=flat&colorA=222222" alt="Status: early release">
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&colorA=222222&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://svelte.dev"><img src="https://img.shields.io/badge/Svelte-FF3E00?style=flat&colorA=222222&logo=svelte&logoColor=white" alt="Svelte"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-AGPL--3.0-3FB950?style=flat&colorA=222222" alt="Licence: AGPL-3.0"></a>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="docs/install-node.md">Add a node</a> ·
  <a href="docs/extensions.md">Extensions</a> ·
  <a href="docs/api/servers.md">API</a> ·
  <a href="#development">Development</a>
</p>

---

One panel manages game servers on as many Linux machines as you like. Each machine runs a small daemon,
**Akagane**, that connects out to the panel, so nodes work behind NAT and need no public certificate.

> [!WARNING]
> Kurogane is an early release. Keep backups of servers you care about.

<p align="center">
  <img src="docs/assets/console.png" alt="A server's console, with its CPU, memory, network and disk use above the live output" width="100%">
</p>

<table>
  <tr>
    <td><img src="docs/assets/servers.png" alt="The list of servers with their state, address, CPU and memory"></td>
    <td><img src="docs/assets/files-light.png" alt="The file manager in the light theme"></td>
  </tr>
</table>

## At a glance

| | |
|---|---|
| **Live console** | Output, commands, CPU and memory in the browser. It picks up where it left off after a lost connection. |
| **Servers keep running** | Restarting the panel or the daemon doesn't stop your game servers. |
| **Locked down** | Game servers run without root or capabilities, on a read-only system, with hard limits on memory, CPU and processes. |
| **Trusted nodes only** | A node enrolls with a one-time token, then the panel and node check each other's certificates. |
| **Crash handling** | Automatic restarts with increasing delays, and out-of-memory kills are reported as such. |
| **Templates** | Games are described in YAML. Minecraft (Paper) is included, and Pterodactyl eggs can be imported. |
| **Files** | A file manager with an editor in the browser, and SFTP. |
| **Backups and schedules** | Backups on the node or in S3-compatible storage, and commands, restarts, backups and webhooks at set times or when something happens. |
| **Mods and plugins** | Search, install and update them, and whole modpacks, from inside the panel. |
| **Databases and domains** | MySQL and MariaDB databases for servers, and addresses managed through Cloudflare. |
| **Teams** | Share a server with chosen permissions. Two-factor sign-in, API keys and an audit log. |
| **Moving in** | Copy servers over from Pterodactyl, or import one over SFTP. |
| **Extensions** | Sandboxed add-ons that can do only what an admin approved. [Install one or write your own](docs/extensions.md). |

## Install

You need Docker with Compose.

```sh
mkdir kurogane && cd kurogane
curl -fLO https://github.com/sinnafuls/kurogane/releases/latest/download/compose.yaml
docker compose up -d --wait
docker compose exec panel kurogane admin create --username admin --email you@example.com
```

Open <http://localhost:8080> and sign in, then [add a node](docs/install-node.md) to run servers on.
HTTPS, settings and backups are in the [install guide](docs/install.md), and new versions in the
[upgrade guide](docs/upgrade.md). [Shirogane](docs/shirogane.md) is the command line client.
[`kurogane-mcp`](docs/assistants.md) lets AI assistants look at your servers.

## Extensions

Extensions add tools to the panel without changing its code. Some ship with it, and others install from a
`.zip` file.

- [Install an extension](docs/extensions.md#installing-an-extension)
- [Write your own](docs/extensions.md#writing-an-extension), or follow the
  [tutorial](docs/extensions-tutorial.md), which goes through a small one from start to finish
- [Extension API](docs/api/extensions.md): the manifest, every permission and every limit

## How it fits together

```text
browser ──HTTPS──▶ Kurogane ◀──gRPC, mutual TLS── Akagane ──▶ Docker
                      │                         (one per node)
                  PostgreSQL
```

| Path | What it holds |
|---|---|
| `crates/kurogane` | The panel: API, sign-in and the web app in one binary |
| `crates/akagane` | The node daemon |
| `web` | The SvelteKit interface |
| `templates` | Game templates |
| `extensions` | The extensions that ship with the panel, with their source |

## Development

You need Rust 1.99.1, Node 24, pnpm 12, PostgreSQL 18 and Docker. The panel and its tests read
`DATABASE_URL`. With `vite dev`, set `KUROGANE_PUBLIC_URL=http://localhost:5173`; `/design` and
`/preview` exist only there.

`tools/check.sh` runs most of what CI runs. `tools/check-api.sh`, `tools/e2e.sh`,
`tools/e2e-node.sh` and `tools/smoke.sh` cover the API document, the browser, a real node and the
Compose setup. Those that run Cargo on your machine first empty its build folder if it is over
10 GB; `KUROGANE_TARGET_MAX_GB` changes the limit.

Under WSL, run the browser tests from a clone on the Linux disk, because `vite dev` starts slowly
from a Windows drive. If each test takes about ten seconds, add `localhost` to the `::1` line in
`/etc/hosts`.

See [CONTRIBUTING.md](CONTRIBUTING.md) before you send a change, and [SECURITY.md](SECURITY.md) to report a security
problem.

## Licence

[AGPL-3.0](LICENSE). Bundled third-party work is credited in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
