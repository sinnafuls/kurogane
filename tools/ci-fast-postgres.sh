#!/usr/bin/env bash
# Stops the PostgreSQL server at DATABASE_URL from waiting for the disk, which makes the many
# databases of the tests quicker. Only for a throwaway server: a power cut would corrupt it.
set -euo pipefail

: "${DATABASE_URL:?set DATABASE_URL to a throwaway PostgreSQL server}"
for setting in fsync synchronous_commit full_page_writes; do
	psql "$DATABASE_URL" -qc "ALTER SYSTEM SET $setting = off"
done
psql "$DATABASE_URL" -qtAc 'SELECT pg_reload_conf()' >/dev/null
