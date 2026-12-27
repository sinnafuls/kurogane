# Progress

Milestone 1, Foundations, is in progress. Nothing after it has started.

## Done

- Cargo workspace (`kurogane`, `kurogane-core`, `kurogane-db`), first migration, error format
- Auth contract: `docs/api/auth.md` and `docs/api/openapi.json`
- Sign-in, sessions, origin checks, rate limits and `kurogane admin create`
- Docker Compose setup, install guide, CI workflow and the check scripts in `tools/`
- Design tokens, restyled shadcn-svelte components, app shell and the `/design` page
- Sign-in page with the 3D tile, session guard, home, not-found page and server list preview
- API, admin command and browser tests, written from the contract

## In progress

- Console preview. Until it is merged, the six browser tests for it fail.
- Then: independent security and design reviews, and fixes

The CI workflow has not run on GitHub yet, because nothing has been pushed.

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
