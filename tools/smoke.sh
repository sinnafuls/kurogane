#!/usr/bin/env bash
# Builds and starts the Compose setup, checks it, restarts it and checks that data survived.
# It uses its own project, `kurogane-smoke`, and deletes that project's volumes afterwards,
# so a real installation is not touched. KUROGANE_PORT picks another port than 8080.
# SMOKE_IMAGE checks an image that is built already, run as a release runs it, without a build,
# and that it has the daemon for both processors.
set -euo pipefail
cd "$(dirname "$0")/.."

export KUROGANE_PORT=${KUROGANE_PORT:-8080}
# Override whatever .env says: these checks are about a local start.
export KUROGANE_PUBLIC_URL=http://localhost:$KUROGANE_PORT
files=()
build=(--build)
if [[ -n ${SMOKE_IMAGE:-} ]]; then
	release_file=$(mktemp)
	tools/release.sh compose "$SMOKE_IMAGE" >"$release_file"
	files=(-f "$release_file")
	build=()
fi
compose() { docker compose "${files[@]}" -p "${SMOKE_PROJECT:-kurogane-smoke}" "$@"; }
url=http://127.0.0.1:$KUROGANE_PORT

finish() {
	local status=$?
	if [[ $status -ne 0 ]]; then
		compose logs --tail 100 >&2 || true
	fi
	compose down --volumes --remove-orphans >/dev/null 2>&1 || true
	[[ -z ${release_file:-} ]] || rm -f "$release_file"
	exit "$status"
}
trap finish EXIT

expect() {
	if [[ $2 != *"$3"* ]]; then
		echo "$1: expected '$3', got '$2'" >&2
		return 1
	fi
	echo "ok: $1"
}

sql() { compose exec -T db psql -U kurogane -d kurogane -tAc "$1"; }
password_hash() { compose exec -T db sha256sum /run/kurogane/postgres_password; }

compose up -d "${build[@]}" --wait --wait-timeout 300

expect health "$(curl -fsS "$url/api/v1/health")" '{"status":"ok"}'
expect "page shell" "$(curl -fsS "$url/sign-in")" '<title>Kurogane</title>'
expect "link preview" "$(curl -fsS "$url/sign-in")" 'property="og:image" content="http'
expect "licences of the Rust code" "$(curl -fsS "$url/rust-licenses.txt" | sed -n 1p)" 'include this Rust code'
expect "favicon" "$(curl -fsS "$url/favicon.svg")" '<svg'

panel=$(compose ps -q panel)
expect "non-root, read-only panel" \
	"$(docker inspect -f '{{.Config.User}} {{.HostConfig.ReadonlyRootfs}} {{.HostConfig.CapDrop}} {{.HostConfig.SecurityOpt}}' "$panel")" \
	'10001:10001 true [ALL] [no-new-privileges:true]'
# Nodes fetch this, and it has to run whatever C library they have.
daemon=/usr/local/share/kurogane/daemon/akagane-$(compose exec -T panel uname -m)
expect "daemon build for nodes" "$(compose exec -T panel "$daemon" --version)" 'akagane '
# ldd has other words for it where the file is not position independent, as on ARM64. It has run
# above, so it is a program of this processor.
linked=$(compose exec -T panel ldd "$daemon" 2>&1 || true)
expect "daemon build is static" "${linked/not a dynamic executable/statically linked}" 'statically linked'
if [[ -n ${SMOKE_IMAGE:-} ]]; then
	# The machine type in the ELF header: 62 is x86-64, 183 is ARM64.
	for wanted in x86_64:62 aarch64:183; do
		expect "daemon for ${wanted%:*}" "$(compose exec -T panel od -An -tu2 -j18 -N2 \
			"/usr/local/share/kurogane/daemon/akagane-${wanted%:*}" | tr -d ' ')" "${wanted#*:}"
	done
fi
expect "database not published" "$(docker inspect -f '{{json .HostConfig.PortBindings}}' "$(compose ps -q db)")" '{}'
expect "password required" "$(compose exec -T -e PGPASSFILE=/dev/null db psql -w -h 127.0.0.1 -U kurogane -c 'select 1' 2>&1 || true)" 'no password supplied'

sql 'CREATE TABLE smoke (kept boolean); INSERT INTO smoke VALUES (true)' >/dev/null
before=$(password_hash)
compose down
compose up -d --wait --wait-timeout 300
expect "data survives a restart" "$(sql 'SELECT kept FROM smoke')" t
expect "password survives a restart" "$(password_hash)" "$before"
expect "health after restart" "$(curl -fsS "$url/api/v1/health")" '{"status":"ok"}'
