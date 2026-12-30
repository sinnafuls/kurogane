#!/usr/bin/env bash
# Milestone 8, server software: a panel, a daemon, Docker and real game servers.
#
#   DATABASE_URL=postgres://… tools/e2e-software.sh [change | kind:version…]
#
# `change` takes one server from Paper to Purpur to Fabric through the API, then to a software
# whose jar is broken, rolls that back and compares the world's hashes, and last runs the file
# steps of a change (download into a new folder, unpack one folder of an archive, trash).
# `kind:version` installs that software, waits for its ready line, stops and deletes it.
# Without arguments it does both, for every template.
#
# It downloads several gigabytes and accepts the Minecraft EULA for servers it deletes again, so
# it is not for CI. Run it as root, which the daemon needs. DATABASE_URL names a PostgreSQL
# server where it may create a database. It removes only what it made, and leaves the images.
set -euo pipefail
cd "$(dirname "$0")/.."

runs=("$@")
((${#runs[@]})) || runs=(change paper:1.21.1 purpur:1.21.1 fabric:1.21.1 quilt:1.21.1
	neoforge:1.21.1 vanilla:1.21.1 forge:1.20.1 forge:1.12.2)

. tools/e2e-node/common.sh

: "${DATABASE_URL:?set DATABASE_URL to a PostgreSQL server where a database may be created}"
for tool in cargo curl jq psql docker node iptables ip sha256sum python3; do
	command -v "$tool" >/dev/null || die "$tool is not installed"
done
[[ $(id -u) == 0 ]] || die 'run it as root: akagane run needs it'

http_port=${E2E_SOFTWARE_HTTP_PORT:-8171}
grpc_port=${E2E_SOFTWARE_GRPC_PORT:-8172}
sftp_port=${E2E_SOFTWARE_SFTP_PORT:-8173}
game_port=${E2E_SOFTWARE_GAME_PORT:-25670}
memory=$((3 * 1024 * 1024 * 1024))
disk=$((20 * 1024 * 1024 * 1024))

run=${E2E_SOFTWARE_PREFIX:-kurogane-software}-$$
set_up

step 'build'
cargo build --locked -p kurogane -p akagane
target=$(realpath -m "${CARGO_TARGET_DIR:-target}")
kurogane=$target/debug/kurogane
akagane=$target/debug/akagane

step 'a panel, a node and its daemon'
! curl -s -m 2 "$url/api/v1/health" >/dev/null || die "something already answers on port $http_port"
psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -qc "CREATE DATABASE $database"
database_made=yes
password=$(head -c 18 /dev/urandom | base64)
printf '%s\n' "$password" | DATABASE_URL=$database_url "$kurogane" admin create \
	--username e2e-admin --email e2e-admin@example.test --password-stdin >/dev/null
start_panel
cookie=$(sign_in e2e-admin "$password")
[[ -n $cookie ]] || die 'signing in gave no cookie'
set_up_two_factor "$password"
created=$(call 201 POST /admin/nodes '{"name":"e2e-node","public_address":"127.0.0.1"}')
node=$(jq -r .node.id <<<"$created")
token=$(jq -r .enrollment.token <<<"$created")
panel_address=$(jq -r .enrollment.panel_address <<<"$created")
call 201 POST "/admin/nodes/$node/allocations" \
	"{\"ip\":\"127.0.0.1\",\"ports\":\"$game_port-$((game_port + 1))\"}" >/dev/null
enroll "$work/daemon"
start_daemon
ok 'the node is online'

sql() { psql "$database_url" -v ON_ERROR_STOP=1 -qtAc "$1"; }

java_of() { # version
	case $1 in
	1.12.*) echo 8 ;;
	1.20.1) echo 17 ;;
	*) echo 21 ;;
	esac
}

# The end of what the install and the server printed.
tail_of_console() {
	console "$work/tail.jsonl" '' --for 3 || return 0
	jq -r 'select(.text) | "    \(.source): \(.text)"' "$work/tail.jsonl" | tail -n 30
}

fail() { # why
	tail_of_console >&2
	die "$1"
}

comes_up() { # seconds
	local deadline=$((SECONDS + ${1:-900})) state
	while :; do
		state=$(get "/servers/$server" | jq -r .status.state)
		[[ $state != running ]] || return 0
		[[ $state != crashed && $state != install_failed ]] || fail "the server is $state"
		((SECONDS < deadline)) || fail "the server is still $state"
		sleep 2
	done
}

stops() {
	power stop
	wait_server offline 180
}

make_server() { # kind, version
	local template body reply
	template=$(get '/admin/templates?limit=100' |
		jq -r --arg slug "minecraft-$1" '.items[] | select(.slug == $slug) | .id')
	[[ -n $template ]] || die "there is no template minecraft-$1"
	body=$(jq -nc --arg name "e2e-$1" --arg template "$template" --arg node "$node" \
		--arg version "$2" --arg image "ghcr.io/pterodactyl/yolks:java_$(java_of "$2")" \
		--argjson port "$game_port" --argjson memory "$memory" --argjson disk "$disk" \
		'{$name, template_id: $template, node_id: $node, $port, $image,
		  variables: {MINECRAFT_VERSION: $version, EULA: "true"},
		  limits: {memory_bytes: $memory, cpu_percent: 400, disk_bytes: $disk}}')
	reply=$(call 202 POST /servers "$body")
	server=$(jq -r .server.id <<<"$reply")
	job_succeeds "$(jq -r .job.id <<<"$reply")" 900
	comes_up
}

remove_server() { # name
	local job
	job=$(call 202 DELETE "/servers/$server" "{\"name\":\"$1\"}" | jq -r .job.id)
	job_succeeds "$job" 300
	[[ -z $(containers) ]] || die "containers are left: $(containers)"
	server=
}

# The line that says the server is ready, as the server itself printed it.
ready_line() {
	# A file, not a pipe: `grep -m` stops reading early, which fails the whole pipeline.
	docker logs "$(game_container)" >"$work/ready.log" 2>&1
	grep -m 1 -E 'Done \([0-9.,]+s\)' "$work/ready.log" || die 'no ready line in the output'
}

install_run() { # kind, version
	step "$1 $2"
	make_server "$1" "$2"
	ready_line
	stops
	remove_server "e2e-$1"
	ok "$1 $2 installs, gets ready and stops"
}

directory_of_server() {
	local found
	found=$(find "$work/daemon" -type d -name "$server" -path '*volumes*' | head -n 1)
	[[ -n $found ]] || found=$(find "$work/daemon" -type f -name server.properties -path "*$server*" |
		head -n 1 | xargs -r dirname)
	[[ -n $found ]] || die "cannot find the files of the server under $work/daemon"
	echo "$found"
}

world_hash() {
	(cd "$(directory_of_server)" && find world* -type f ! -name session.lock -print0 |
		sort -z | xargs -0 sha256sum) >"$work/world.sums"
	grep -q level.dat "$work/world.sums" || die 'there is no world'
	sha256sum <"$work/world.sums" | cut -d' ' -f1
}

seed_of_world() {
	send seed 'Seed: \['
	jq -r 'select(.text) | .text' "$work/send.jsonl" | grep -oE 'Seed: \[-?[0-9]+\]' | tail -n 1
}

change_is_over() { # change
	get "/servers/$server/changes" |
		jq -e --arg id "$1" '.[] | select(.id == $id)
			| .status | . == "succeeded" or . == "failed" or . == "rolled_back"' >/dev/null
}

change_ends() { # change, wanted status
	local found
	wait_for "change $1 to end" 1200 change_is_over "$1"
	found=$(get "/servers/$server/changes" | jq -c --arg id "$1" '.[] | select(.id == $id)')
	[[ $(jq -r .status <<<"$found") == "$2" ]] || fail "expected $2: $found"
	echo "  $(jq -r '"\(.title): \(.status) \(.error // "")"' <<<"$found")"
}

software() { # kind, version, start
	call 202 POST "/servers/$server/software" \
		"$(jq -nc --arg kind "$1" --arg version "$2" --argjson start "$3" \
			'{$kind, $version, $start}')" | jq -r .id
}

roll_back() { # change
	call 202 POST "/servers/$server/changes/$1/rollback" '{}' >/dev/null
	change_ends "$1" rolled_back
}

change_run() {
	local seed id before after command
	step 'Paper, then Purpur, then Fabric, on one server'
	make_server paper 1.21.1
	seed=$(seed_of_world)
	[[ -n $seed ]] || die 'the world has no seed'
	for kind in purpur fabric; do
		id=$(software "$kind" 1.21.1 false)
		change_ends "$id" succeeded
		comes_up
		[[ $(get "/servers/$server/software" | jq -r .kind) == "$kind" ]] ||
			die "the server is not $kind"
		[[ $(seed_of_world) == "$seed" ]] || die "$kind has another world"
		ready_line
		ok "$kind runs the same world"
	done

	step 'a software whose jar is broken, and its rollback'
	stops
	before=$(world_hash)
	# The test breaks Vanilla: its install ends with a jar that is none.
	sql "UPDATE templates SET definition = jsonb_set(definition, '{install,script}',
		to_jsonb((definition #>> '{install,script}') || E'\necho broken >server.jar\n'))
		WHERE slug = 'minecraft-vanilla'"
	id=$(software vanilla 1.21.1 true)
	change_ends "$id" failed
	# The crashed server is restarted by its node until the rollback stops it.
	roll_back "$id"
	[[ $(get "/servers/$server/software" | jq -r .kind) == fabric ]] ||
		die 'the settings were not put back'
	after=$(world_hash)
	[[ $before == "$after" ]] || die "the world differs after the rollback: $before $after"
	ok "the world is as it was ($after)"
	power start
	comes_up
	[[ $(seed_of_world) == "$seed" ]] || die 'the rolled back server has another world'
	ready_line
	ok 'Fabric runs again after the rollback'

	step 'the file steps of a change, on the real daemon'
	stops
	python3 - "$work/pack.zip" <<-'PY'
		import sys, zipfile
		with zipfile.ZipFile(sys.argv[1], "w") as pack:
		    pack.writestr("overrides/config/e2e/settings.txt", "from the pack\n")
		    pack.writestr("elsewhere/not-wanted.txt", "no\n")
	PY
	curl -fsS -m 60 -X PUT -H "origin: $origin" -H "cookie: $cookie" \
		-H 'content-type: application/octet-stream' --data-binary "@$work/pack.zip" \
		"$url/api/v1/servers/$server/files/content?path=%2Fpack.zip" >/dev/null
	local about jar
	about=$(curl -fsS https://piston-meta.mojang.com/mc/game/version_manifest_v2.json |
		jq -r '.versions[] | select(.id == "1.21.1") | .url')
	jar=$(curl -fsS "$about" | jq -c .downloads.server)
	command=$(jq -nc --argjson jar "$jar" '{of: "planned", start: false, plan: {
		settings: null, install: false, files: [
			{step: "download", url: $jar.url, path: "e2e/new/folder/server.jar",
			 hashes: [{kind: "sha1", hex: $jar.sha1}], hosts: ["piston-data.mojang.com"],
			 max_bytes: 268435456},
			{step: "unpack", archive: "pack.zip", folder: "overrides", destination: "",
			 format: "zip"},
			{step: "trash", paths: ["pack.zip"]}]}}')
	id=$(cat /proc/sys/kernel/random/uuid)
	# Nothing in the API asks for file steps yet. A change that is preparing goes on when the panel
	# starts, so one is stored and held back, by a lock on what it reads first, until the node is
	# connected again.
	sql "BEGIN; LOCK TABLE integration_settings; SELECT pg_sleep(45); COMMIT" >/dev/null &
	local lock=$!
	sleep 1
	sql "INSERT INTO server_changes
		(id, server_id, kind, title, status, notes, request, before, was_on, created_by)
		SELECT '$id', s.id, 'update', 'File steps', 'preparing', '{}', \$j\$$command\$j\$::jsonb,
		       jsonb_build_object('template_id', s.template_id, 'image', s.image,
		                          'command', s.startup, 'variables', '{}'::jsonb),
		       false, s.owner_id
		FROM servers s WHERE s.id = '$server'"
	stop_process "$panel_pid"
	panel_pid=
	start_panel
	wait_for 'the node to be online again' 40 node_state_is online
	wait "$lock"
	change_ends "$id" succeeded
	local files
	files=$(directory_of_server)
	[[ $(sha1sum "$files/e2e/new/folder/server.jar" | cut -d' ' -f1) == "$(jq -r .sha1 <<<"$jar")" ]] ||
		die 'the downloaded file is not there'
	[[ $(<"$files/config/e2e/settings.txt") == 'from the pack' ]] || die 'the folder was not unpacked'
	[[ ! -e $files/elsewhere && ! -e $files/overrides && ! -e $files/pack.zip ]] ||
		die 'more than the folder was unpacked, or the archive is still there'
	ok 'download into new folders, unpacking one folder and the trash work'
	remove_server e2e-paper
}

for wanted in "${runs[@]}"; do
	if [[ $wanted == change ]]; then
		change_run
	else
		install_run "${wanted%%:*}" "${wanted##*:}"
	fi
done
echo "PASSED: ${runs[*]}"
