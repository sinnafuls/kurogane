#!/usr/bin/env bash
# Builds what the browser tests need and runs them. DATABASE_URL must point at a PostgreSQL
# server where the tests may create databases. Arguments go to Playwright.
set -euo pipefail
cd "$(dirname "$0")/.."

: "${DATABASE_URL:?set DATABASE_URL to a PostgreSQL server the tests may create databases on}"

# The web app first: the binary embeds it.
(cd web && pnpm build)
cargo build --locked -p kurogane
cd web
pnpm test:e2e "$@"
