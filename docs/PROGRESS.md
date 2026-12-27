# Progress

Milestone 1, Foundations, is done. Milestone 2 is under way: its shared
base is written, and the parallel tasks below are being built.

## Done

- Cargo workspace (`kurogane`, `kurogane-core`, `kurogane-db`), first migration, error format
- Auth contract: `docs/api/auth.md` and `docs/api/openapi.json`
- Sign-in, sessions, origin checks, rate limits and `kurogane admin create`
- Docker Compose setup, install guide, CI workflow and the check scripts in `tools/`
- Design tokens, restyled shadcn-svelte components, app shell and the `/design` page
- Sign-in page with the 3D tile, session guard, home, not-found page, and the server list and
  console previews
- API, admin command and browser tests, written from the contract
- Security and design reviews, and fixes for most of what they found
- The owner approved the server list and console designs at 1440 px and 390 px on 2026-12-27,
  as of commit `bcd3256`, with one change since: a 14 px copy icon
- CI passes on GitHub
- Sign-in over HTTPS works behind the Caddy example in `docs/install.md`. Tested on 2026-12-27
  with Caddy 2.11.9 and a local certificate authority, not with a public domain and certificate

## In progress

Milestone 2:

- Shared base, done: server lifecycle and permissions in `kurogane-core`, the protocol in `kurogane-proto`, the
  migration `0002`, the API types, the template format with the Minecraft Paper template, the
  panel's in-memory hub for nodes, and the contracts `docs/api/servers.md` and `docs/nodes.md`
- In progress: the five parallel tasks in the plan below

## Known problems

- Ten wrong passwords lock an account's sign-in for up to 15 minutes, whoever sends them.
  Restarting the panel clears it. The owner accepts this for now; milestone 5 adds a limit per
  account and network.
- Because a username and its email address share one count, a locked account can reveal that
  the two belong together. If the table of counts is full, unknown names are not limited by
  name, which can reveal which names exist. The limit per address still applies.
- The minimum Docker version in `docs/install.md`, Engine 25, is an estimate. Only 29.10.2 was
  tried.
- The image has not been built for ARM64.
- Only Chromium has been tested.

## Blocked

Nothing.

## Plan for milestone 2: one server, end to end

First, one person writes what everything else builds on, and commits it: the `.proto` files, the
migration, the server state machine, permissions and the API contract. Then five tasks run in
parallel, each with its own branch and files:

| Task | Depends on | Proof |
| --- | --- | --- |
| Panel: node enrolment and the gRPC stream | Contract | A node enrols with a one-time token; a reused token is refused |
| Node daemon: container lifecycle and the built-in Minecraft template, on Linux | Contract | Tests for install, start, stop, crash and out-of-memory |
| Panel: server API, jobs and the console WebSocket | Contract | Tests for resuming the console and for the "lines skipped" marker |
| Web: live server list, console, create server, add node | Contract, approved designs | Browser tests |
| Tests written from the spec, not from the code | Contract | Restarting the panel or the daemon leaves the server running and the console resumes |

Screens without a design, such as create server and add node, are shown to the owner before they
are built.

Merge order: enrolment and the daemon, then the server API, then the web app, with the tests
alongside. The full checks run after each merge. Then a real Minecraft server is installed,
started, sent commands and stopped from the browser, and a security review and a design review
follow.

The milestone is done when:

- A node enrols with a one-time token, and a reused token is refused
- A Minecraft server installs, starts, takes console commands and stops cleanly from the browser
- Restarting the panel or the daemon leaves the server running and the console resumes
- Every lifecycle transition has a test, including crash and out-of-memory

## Decisions

In `docs/decisions/`.

## Developing

PostgreSQL 18, Rust 1.99.1, Node 24 and pnpm 12. The panel needs `DATABASE_URL`. With
`vite dev`, set `KUROGANE_PUBLIC_URL=http://localhost:5173` so the origin check passes.

`/design` and `/preview/servers` exist only under `vite dev`. `tools/check.sh` runs the checks
CI runs; `tools/check-api.sh`, `tools/e2e.sh` and `tools/smoke.sh` cover the API document, the
browser tests and the Compose setup.

If browser tests take about ten seconds each under WSL, look at `/etc/hosts`. WSL does not give
`localhost` an IPv6 address there, so that lookup goes to DNS and waits for a timeout. Add
`localhost` to the `::1` line, and set `generateHosts=false` under `[network]` in
`/etc/wsl.conf` so that WSL keeps the change. GitHub's machines are not affected.
