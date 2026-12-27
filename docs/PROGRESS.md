# Progress

Milestone 1, Foundations, is built and waiting for the owner's review. Nothing after it has started.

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

## Waiting for the owner

- Approval of the server list and console designs at 1440 px and 390 px
- A first run of the CI workflow on GitHub; nothing has been pushed yet

## Known problems

- Ten wrong passwords lock an account's sign-in for up to 15 minutes, whoever sends them.
- Because a username and its email address share one count, a locked account can reveal that
  the two belong together. If the table of counts is full, unknown names are not limited by
  name, which can reveal which names exist. The limit per address still applies.
- The built app does not include the licence texts of its bundled fonts and libraries.

## Blocked

Nothing.

## Decisions

In `docs/decisions/`.

## Developing

PostgreSQL 18, Rust 1.99.1, Node 24 and pnpm 12. The panel needs `DATABASE_URL`. With
`vite dev`, set `KUROGANE_PUBLIC_URL=http://localhost:5173` so the origin check passes.

`/design` and `/preview/servers` exist only under `vite dev`. `tools/check.sh` runs the checks
CI runs; `tools/check-api.sh`, `tools/e2e.sh` and `tools/smoke.sh` cover the API document, the
browser tests and the Compose setup.
