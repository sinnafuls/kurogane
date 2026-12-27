# Progress

Milestone 1, Foundations, is done. Milestone 2, one server end to end, is built and waits for
the owner's review. Milestone 3 has not been started.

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

Milestone 2:

- Node enrolment with one-time tokens, the node gateway, and the pages and API for nodes and ports
- `akagane`, the node daemon: installs, runs, confines, measures and removes game servers in Docker
- Server API, jobs, the supervisor that brings servers back in step after a restart, and the
  console socket
- Live server list, console, create-server and nodes pages, the add-node dialog, and a palette on
  Ctrl+K that finds servers and pages
- Reviews of security, authorization, the daemon and the design. What they found is fixed, apart
  from what is listed under known problems
- On 2026-12-27 a real Minecraft server was run from the browser alone, by a script, once in full:
  sign in, add and enroll a node, add a port, create, install, start, send commands, stop, start
  and stop again. The panel and the daemon were each restarted with the console open; the
  container stayed the same, and no console line was repeated or skipped

`tools/e2e-node.sh` repeats that through the API instead of the browser. CI runs it with `--fast`,
which uses a tiny server and does not download Minecraft.

## In progress

Nothing. The owner's review of milestone 2 comes next.

## Known problems

- Ten wrong passwords lock an account's sign-in for up to 15 minutes, whoever sends them.
  Restarting the panel clears it. The owner accepts this for now; milestone 5 adds a limit per
  account and network.
- Because a username and its email address share one count, a locked account can reveal that
  the two belong together. If the table of counts is full, unknown names are not limited by
  name, which can reveal which names exist. The limit per address still applies.
- If the firewall rules that keep game servers from the cloud metadata address cannot be put back,
  servers that already run are not stopped; new ones do not start. Only `169.254.0.0/16` is
  blocked, and some clouds use other addresses.
- Those rules are checked every 5 seconds, so removing them leaves a gap of up to that long.
- A node has no limits of its own on what the panel may ask of it, apart from refusing ports below
  1024: not on addresses, memory, CPU, image registries or install time. A panel that is taken over
  could use the whole machine.
- The Minecraft template names its images by tag, not by digest, and a node does not pull an image
  again once it has it. Paper's checksum comes from the same place as its download address, so it
  catches a damaged download, not a compromised source.
- The node port accepts connections without a certificate, because enrolling needs that. Each other
  call has to check the certificate itself. The only one today does; a shared check should come
  before more are added.
- Looking up another user's job takes one database query more than looking up one that does not
  exist. Telling them apart by timing would need the job's ID.
- A template variable used in a startup command is not quoted for the shell. It can run commands
  only inside the server's own container. The bundled template has none; settle this before eggs
  can be imported.
- For up to 30 seconds after a node is lost, its servers still show their last state. A command
  sent then is refused with a notice, but its echo stays in the console.
- A delete stays under way for as long as a connected node keeps refusing it.
- Suspending a server has no API yet.
- A server name cannot hold the joiners that Persian and some Indic scripts use.
- Browser tests on the development pages, and one daemon test of install timeouts, have failed
  while the machine was heavily loaded, and passed when it was not.
- `vite dev` starts slowly from a Windows drive under WSL (28 seconds against 4), which breaks the
  browser tests. Run them from a clone on the Linux disk.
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

`/design` and the pages under `/preview` exist only under `vite dev`. `tools/check.sh` runs the checks
CI runs; `tools/check-api.sh`, `tools/e2e.sh` and `tools/smoke.sh` cover the API document, the
browser tests and the Compose setup.

Cargo never removes what earlier builds left. The scripts above that build run
`tools/trim-target.sh` first, which empties the build folder once it is over 10 GB; set
`KUROGANE_TARGET_MAX_GB` for another limit. After a plain `cargo build`, run it yourself.

If browser tests take about ten seconds each under WSL, look at `/etc/hosts`. WSL does not give
`localhost` an IPv6 address there, so that lookup goes to DNS and waits for a timeout. Add
`localhost` to the `::1` line, and set `generateHosts=false` under `[network]` in
`/etc/wsl.conf` so that WSL keeps the change. GitHub's machines are not affected.
