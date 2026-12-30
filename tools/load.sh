#!/usr/bin/env bash
# The load test of docs/performance.md: a release build of the panel, its own PostgreSQL,
# 50 simulated nodes, 1,000 servers and 50 people. Needs Linux, Rust and Docker.
# LOAD_SECONDS and LOAD_WARMUP change how long it measures and warms up, LOAD_LOG keeps the
# panel's log in a file, and LOAD_PG names the database container.
set -euo pipefail
cd "$(dirname "$0")/.."

container=${LOAD_PG:-kg-load-pg}
target=${CARGO_TARGET_DIR:-target}
image=$(sed -n 's/.*image: &postgres *//p' deploy/compose.yaml)
work=$(mktemp -d)
started=
cleanup() {
	rm -rf "$work"
	if [ -n "$started" ]; then docker rm -f -v "$container" >/dev/null; fi
}
trap cleanup EXIT

cargo build --release --locked -p kurogane --bin kurogane
# Kept aside: building the example must not be able to change what is measured.
cp "$target/release/kurogane" "$work/kurogane"
cargo build --release --locked -p kurogane --example load

# A port that is free, on this machine only. The settings are PostgreSQL's own.
docker run -d --name "$container" -e POSTGRES_PASSWORD=load -e POSTGRES_DB=kurogane \
	-p 127.0.0.1::5432 "$image" >/dev/null
started=1
until docker exec "$container" pg_isready -q -h 127.0.0.1 -U postgres; do sleep 0.5; done
port=$(docker port "$container" 5432/tcp | head -1 | sed 's/.*://')

ulimit -n 8192 2>/dev/null || true
KUROGANE_BIN="$work/kurogane" DATABASE_URL="postgres://postgres:load@127.0.0.1:$port/kurogane" \
	"$target/release/examples/load"
