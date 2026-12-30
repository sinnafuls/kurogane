#!/usr/bin/env bash
# Milestone 8, mods and modpacks: a panel, a daemon, Docker, the real sources and real servers.
#
#   DATABASE_URL=postgres://… tools/e2e-content.sh [mod plugin adrenaserver curseforge blocked ftb]
#
# `mod` installs a Modrinth mod and what it needs on Fabric, `plugin` a Hangar plugin and what it
# needs on Paper. `adrenaserver`, `curseforge` and `ftb` install a modpack until the server runs;
# `adrenaserver` is then rolled back. `blocked` asks for a pack whose author keeps one file to
# CurseForge, and cancels the wait. Without arguments it does all of them.
#
# The CurseForge key is `CURSEFORGE_KEY` in the file that E2E_CONTENT_KEYS names
# (spec/test-keys.env by default). Without one the two CurseForge runs and `ftb` are skipped.
#
# It downloads several gigabytes and accepts the Minecraft EULA for servers it deletes again, so
# it is not for CI. Run it as root, which the daemon needs. DATABASE_URL names a PostgreSQL
# server where it may create a database. It removes only what it made, and leaves the images.
set -euo pipefail
cd "$(dirname "$0")/.."

runs=("$@")
((${#runs[@]})) || runs=(mod plugin adrenaserver curseforge blocked ftb)

. tools/e2e-node/common.sh

: "${DATABASE_URL:?set DATABASE_URL to a PostgreSQL server where a database may be created}"
for tool in cargo curl jq psql docker node iptables ip sha256sum python3; do
	command -v "$tool" >/dev/null || die "$tool is not installed"
done
[[ $(id -u) == 0 ]] || die 'run it as root: akagane run needs it'

http_port=${E2E_CONTENT_HTTP_PORT:-8181}
grpc_port=${E2E_CONTENT_GRPC_PORT:-8182}
sftp_port=${E2E_CONTENT_SFTP_PORT:-8183}
game_port=${E2E_CONTENT_GAME_PORT:-25680}
memory=$((6 * 1024 * 1024 * 1024))
disk=$((30 * 1024 * 1024 * 1024))
keys=${E2E_CONTENT_KEYS:-spec/test-keys.env}

run=${E2E_CONTENT_PREFIX:-kurogane-content}-$$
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

# The key goes from its file to the panel through pipes only: never an argument or a variable.
key_body() {
	python3 - "$keys" <<-'PY'
		import json, sys
		try:
		    lines = open(sys.argv[1], encoding="utf-8").read().splitlines()
		except OSError:
		    sys.exit(1)
		for line in lines:
		    name, _, value = line.partition("=")
		    value = value.strip().strip("\"'")
		    if name.strip() == "CURSEFORGE_KEY" and value:
		        print(json.dumps({"key": value, "enabled": True}))
		        sys.exit(0)
		sys.exit(1)
	PY
}

curseforge=
if key_body >/dev/null; then
	status=$(key_body | curl -sS -m 60 -o "$work/reply" -w '%{http_code}' -X PATCH \
		-H "origin: $origin" -H "cookie: $cookie" -H 'content-type: application/json' \
		--data-binary @- "$url/api/v1/admin/integrations/curseforge")
	[[ $status == 200 ]] || die "the CurseForge key was not taken: $status"
	[[ $(jq -r '.problem // empty' "$work/reply") == '' ]] ||
		die "CurseForge: $(jq -r .problem "$work/reply")"
	curseforge=yes
	ok 'the CurseForge key is accepted'
fi

# The end of what the install and the server printed.
tail_of_console() {
	console "$work/tail.jsonl" '' --for 3 || return 0
	jq -r 'select(.text) | "    \(.source): \(.text)"' "$work/tail.jsonl" | tail -n 60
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

make_server() { # name, kind, version
	local template body reply
	template=$(get '/admin/templates?limit=100' |
		jq -r --arg slug "minecraft-$2" '.items[] | select(.slug == $slug) | .id')
	[[ -n $template ]] || die "there is no template minecraft-$2"
	body=$(jq -nc --arg name "$1" --arg template "$template" --arg node "$node" \
		--arg version "$3" --arg image "ghcr.io/pterodactyl/yolks:java_21" \
		--argjson port "$game_port" --argjson memory "$memory" --argjson disk "$disk" \
		'{$name, template_id: $template, node_id: $node, $port, $image,
		  variables: {MINECRAFT_VERSION: $version, EULA: "true"},
		  limits: {memory_bytes: $memory, cpu_percent: 600, disk_bytes: $disk}}')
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

# The server's output since it last started, in $work/server.log.
output() {
	# A file, not a pipe: `grep -m` stops reading early, which fails the whole pipeline.
	docker logs "$(game_container)" >"$work/server.log" 2>&1
}

printed() { # pattern
	output
	grep -m 1 -E -e "$1" "$work/server.log" || fail "the server did not print $1"
}

restart() {
	power stop
	wait_server offline 180
	power start
	comes_up
}

# Installs the first hit of a search that has this title, and prints what was added.
install_found() { # source, title
	local found
	found=$(get "/servers/$server/content/search?q=$(jq -rn --arg q "$2" '$q | @uri')" |
		jq -c --arg source "$1" --arg title "$2" \
			'[.items[] | select(.source == $source and .title == $title)][0]
			 | {items: [{source, project_id}]}')
	[[ $(jq -r '.items[0].source' <<<"$found") == "$1" ]] || die "$1 has no $2"
	call 200 POST "/servers/$server/content/plan" "$found" >"$work/plan.json"
	jq -r '.items[] | "  plan: \(.title) \(.version.name) \(if .dependency then "(dependency)" else "" end)"' \
		"$work/plan.json" >&2
	call 200 POST "/servers/$server/content/install" "$found"
}

listed() { # title
	get "/servers/$server/content" | jq -e --arg title "$1" \
		'.items[] | select(.title == $title and .enabled and .source != null)' >/dev/null ||
		die "$1 is not listed: $(get "/servers/$server/content")"
}

mod_run() {
	step 'a Modrinth mod with a dependency, on Fabric'
	make_server e2e-mod fabric 1.21.1
	local added
	added=$(install_found modrinth 'Architectury API')
	[[ $(jq length <<<"$added") -ge 2 ]] || die "no dependency was installed: $added"
	listed 'Architectury API'
	listed 'Fabric API'
	restart
	printed '(- architectury |Loading [0-9]+ mods)'
	printed '- architectury '
	printed '- fabric-api '
	remove_server e2e-mod
	ok "mod passed: $(jq -r 'map("\(.title) \(.version)") | join(", ")' <<<"$added")"
}

plugin_run() {
	step 'a Hangar plugin with a dependency, on Paper'
	make_server e2e-plugin paper 1.21.1
	local added
	added=$(install_found hangar 'ViaBackwards')
	[[ $(jq length <<<"$added") -ge 2 ]] || die "no dependency was installed: $added"
	listed 'ViaVersion'
	listed 'ViaBackwards'
	restart
	printed 'Enabling ViaVersion'
	printed 'Enabling ViaBackwards'
	remove_server e2e-plugin
	ok "plugin passed: $(jq -r 'map("\(.title) \(.version)") | join(", ")' <<<"$added")"
}

change_over() { # change
	get "/servers/$server/changes" |
		jq -e --arg id "$1" '.[] | select(.id == $id) | .status
			| . == "succeeded" or . == "failed" or . == "rolled_back"
				or . == "waiting_for_files"' >/dev/null
}

change_of() { # change
	get "/servers/$server/changes" | jq -c --arg id "$1" '.[] | select(.id == $id)'
}

change_ends() { # change, wanted status
	local found
	wait_for "change $1 to end" 1800 change_over "$1"
	found=$(change_of "$1")
	[[ $(jq -r .status <<<"$found") == "$2" ]] || fail "expected $2: $found"
	echo "  $(jq -r '"\(.title): \(.status) \(.error // "")"' <<<"$found")"
}

ask_pack() { # source, project, version
	call 202 POST "/servers/$server/modpacks" \
		"$(jq -nc --arg source "$1" --arg project_id "$2" --arg version_id "$3" \
			'{$source, $project_id, $version_id, accept_eula: true, new_world: true}')" |
		jq -r .id
}

# Installs a pack over a new Vanilla server, and leaves the server running. Sets `change`.
install_pack() { # name, source, project, version
	make_server "$1" vanilla 1.21.1
	change=$(ask_pack "$2" "$3" "$4")
	change_ends "$change" succeeded
	comes_up 1200
	get "/servers/$server/modpacks/current" >"$work/current.json"
	echo "  pack: $(jq -r '"\(.name) \(.version_name)"' "$work/current.json")"
	echo "  software: $(get "/servers/$server/software" | jq -r '"\(.kind) \(.version) \(.loader // "")"')"
	echo "  files changed since: $(jq -r '.changed_files | length' "$work/current.json")"
	output
	grep -m 1 -E 'Loading [0-9]+ mods|Done \(' "$work/server.log" || true
	printed 'Done \([0-9.,]+s\)'
}

adrenaserver_run() {
	step 'the Modrinth pack Adrenaserver, and its rollback'
	install_pack e2e-adrenaserver modrinth H9OFWiay 7U9BhPKK
	get "/servers/$server/content" |
		jq -r '"  \(.items | length) mods, \([.items[] | select(.from_pack)] | length) from the pack"'
	call 202 POST "/servers/$server/changes/$change/rollback" '{}' >/dev/null
	change_ends "$change" rolled_back
	comes_up
	[[ $(get "/servers/$server/software" | jq -r .kind) == vanilla ]] || die 'still not Vanilla'
	[[ $(get "/servers/$server/modpacks/current") == null ]] || die 'the pack is still recorded'
	# Vanilla takes no mods, so what is left is looked for in the files.
	get "/servers/$server/files?path=/" | jq -e 'all(.. | .name? // empty; . != "mods")' >/dev/null ||
		die 'mods of the pack are left'
	remove_server e2e-adrenaserver
	ok 'adrenaserver passed, and was rolled back'
}

curseforge_run() {
	step "a CurseForge pack: CobbleGalaxy (project 1209890, file 10420358)"
	install_pack e2e-curseforge curseforge 1209890 10420358
	remove_server e2e-curseforge
	ok 'curseforge passed'
}

blocked_run() {
	step 'a CurseForge pack with a file that others may not download (1714524, file 9024757)'
	make_server e2e-blocked vanilla 1.21.1
	change=$(ask_pack curseforge 1714524 9024757)
	change_ends "$change" waiting_for_files
	change_of "$change" | jq -r '.blocked[] | "  blocked: \(.name) \(.page_url)"'
	call 204 POST "/servers/$server/changes/$change/cancel" '{}' >/dev/null
	remove_server e2e-blocked
	ok 'blocked passed: the change waited'
}

ftb_run() {
	# Its files on CurseForge's hosts are asked of CurseForge, so this needs the key, and a pack
	# whose authors all let others download.
	step 'an FTB pack: StoneBlock 3 (pack 100, version 100638)'
	install_pack e2e-ftb ftb 100 100638
	remove_server e2e-ftb
	ok 'ftb passed'
}

passed=()
for wanted in "${runs[@]}"; do
	if [[ $wanted == @(curseforge|blocked|ftb) && -z $curseforge ]]; then
		echo "SKIPPED: $wanted: no CURSEFORGE_KEY in $keys"
		continue
	fi
	"${wanted}_run"
	passed+=("$wanted")
done
echo "PASSED: ${passed[*]}"
