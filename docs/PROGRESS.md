# Progress

Milestone 1, Foundations, is in progress. Nothing after it has started.

## Done

- Cargo workspace (`kurogane`, `kurogane-core`, `kurogane-db`), first migration, error format
- Auth contract: `docs/api/auth.md` and `docs/api/openapi.json`
- SvelteKit app, design tokens, generated shadcn-svelte components, shared status pill,
  element tile, meter and page header

## In progress

- Auth endpoints and the admin command
- Restyled components, app shell and `/design`
- Sign-in page, server list and console previews
- Docker Compose, CI, client generation check
- Tests written from the contract

## Blocked

Nothing.

## Decisions

In `docs/decisions/`.

## Developing

PostgreSQL 18, Rust 1.99.1, Node 24 and pnpm 12. The panel needs `DATABASE_URL`. With
`vite dev`, set `KUROGANE_PUBLIC_URL=http://localhost:5173` so the origin check passes.
