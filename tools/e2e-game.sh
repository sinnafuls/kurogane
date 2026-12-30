#!/usr/bin/env bash
# Milestone 8 for real: the players, worlds, config, crash, icon, sleep, trash, clone, import,
# change and bulk features against a panel, a daemon, Docker and Minecraft servers.
#
#   DATABASE_URL=postgres://… tools/e2e-game.sh [part…]
#
# The parts are players worlds config crash icon sleep trash clone import change bulk; without
# arguments all of them run. Each makes the servers it needs and deletes them, so it can run
# alone, and a part that fails does not stop the others. Every check says what was expected and
# what came.
#
# It downloads Paper, Purpur and NeoForge, accepts the Minecraft EULA for servers it deletes
# again, and waits minutes for servers to fall asleep, so it is not for CI. Run it as root,
# which the daemon needs. DATABASE_URL names a PostgreSQL server where it may create a
# database. It removes what it made, also when it fails, and the images it had to pull. It
# needs about 10 GiB of free disk and 8 GiB of free memory.
set -euo pipefail
cd "$(dirname "$0")/.."

all=(players worlds config crash icon sleep trash clone import change bulk)
parts=("$@")
((${#parts[@]})) || parts=("${all[@]}")
for part in "${parts[@]}"; do
	[[ " ${all[*]} " == *" $part "* ]] || {
		echo "usage: $0 [${all[*]}]" >&2
		exit 2
	}
done

. tools/e2e-node/common.sh

: "${DATABASE_URL:?set DATABASE_URL to a PostgreSQL server where a database may be created}"
for tool in cargo curl jq psql docker node iptables ip sha256sum python3 unzip; do
	command -v "$tool" >/dev/null || die "$tool is not installed"
done
[[ $(id -u) == 0 ]] || die 'run it as root: akagane run needs it'

http_port=${E2E_GAME_HTTP_PORT:-8741}
grpc_port=${E2E_GAME_GRPC_PORT:-8742}
# And the next one, for the second daemon.
sftp_port=${E2E_GAME_SFTP_PORT:-8743}
source_port=${E2E_GAME_SOURCE_PORT:-8745}
# Ten ports for the node, and ten after them for the second.
game_port=${E2E_GAME_PORT:-25710}
memory=$((2 * 1024 * 1024 * 1024))
disk=$((12 * 1024 * 1024 * 1024))
sftp_image=atmoz/sftp:alpine
old=1.21.1
new=26.3
data=crates/kurogane/src/game/testdata
steve=5627dd98-e6be-3c21-b8a8-e92344183641

run=${E2E_GAME_PREFIX:-kurogane-game}-$$
set_up

# The parts run in subshells, so that one that fails leaves the others to run. What a part may
# change and the end has to know is kept in files.
pulled=$work/pulled
: >"$pulled"
stop_saved() { # file with a process ID
	[[ ! -f $1 ]] || stop_process "$(<"$1")"
}
finish() {
	local status=$? image
	set +e
	docker rm -f -v "$run-source" >/dev/null 2>&1
	panel_pid=$(cat "$work/panel.pid" 2>/dev/null)
	daemon_pid=$(cat "$work/daemon.pid" 2>/dev/null)
	second_pid=$(cat "$work/second.pid" 2>/dev/null)
	mapfile -t images <"$pulled"
	(exit "$status")
	(cleanup)
	status=$?
	for image in "${images[@]}"; do
		docker rmi "$image" >/dev/null 2>&1
	done
	exit "$status"
}
trap finish EXIT

pull() { # image
	docker image inspect "$1" >/dev/null 2>&1 && return 0
	docker pull -q "$1" >/dev/null
	echo "$1" >>"$pulled"
}

# What was expected and what came. A check that fails is noted, and the part goes on.
check() { # what, expected, got
	if [[ $2 == "$3" ]]; then
		echo "ok: $1 (expected ${2:-nothing}, got ${3:-nothing})"
	else
		echo "FAIL: $1: expected ${2:-nothing}, got ${3:-nothing}" | tee -a "$work/failures" >&2
	fi
}
has() { # what, expected text, got
	if [[ $3 == *"$2"* ]]; then
		echo "ok: $1 (expected '$2', got '$3')"
	else
		echo "FAIL: $1: expected '$2', got '$3'" | tee -a "$work/failures" >&2
	fi
}

# The status of a request; the body is left in $work/reply and the headers in $work/headers.
request() { # method, path, curl arguments
	local method=$1 path=$2
	shift 2
	curl -sS -m 120 -o "$work/reply" -D "$work/headers" -w '%{http_code}' -X "$method" \
		-H "origin: $origin" -H "cookie: $cookie" "$@" "$url/api/v1$path"
}
json() { # method, path, body; the status
	request "$1" "$2" -H 'content-type: application/json' --data-binary "$3"
}
code_of_reply() { jq -r '.code // empty' "$work/reply" 2>/dev/null || true; }
sql() { psql "$database_url" -v ON_ERROR_STOP=1 -qtAc "$1"; }
encoded() { jq -rn --arg text "$1" '$text | @uri'; }
upload() { # path on the server, local file; the status
	request PUT "/servers/$server/files/content?path=$(encoded "$1")" \
		-H 'content-type: application/octet-stream' --data-binary "@$2"
}
put_file() { # path on the server, local file
	local status
	status=$(upload "$1" "$2")
	[[ $status == 204 ]] || die "uploading $1: $status $(cat "$work/reply")"
}
put_text() { # path on the server, content
	printf '%s' "$2" >"$work/text"
	put_file "$1" "$work/text"
}

directory() { echo "$work/daemon/servers/$server"; }
hashes() { # directory, names below it (all when none)
	local from=$1
	shift
	(cd "$from" && find "${@:-.}" -type f -print0 | sort -z | xargs -0 -r sha256sum)
}
digest() { hashes "$@" | sha256sum | cut -c1-16; }

property() { # key, value, while the server is off
	local file
	file=$(directory)/server.properties
	sed "s/^$1=.*/$1=$2/" "$file" >"$work/server.properties"
	grep -q "^$1=" "$work/server.properties" || echo "$1=$2" >>"$work/server.properties"
	put_file /server.properties "$work/server.properties"
}

java_of() { # version
	case $1 in
	26.*) echo 25 ;;
	*) echo 21 ;;
	esac
}

# Sends the request to create a server; sets `server` and `job`.
order_server() { # name, kind, version
	local template body reply
	template=$(get '/admin/templates?limit=100' |
		jq -r --arg slug "minecraft-$2" '.items[] | select(.slug == $slug) | .id')
	[[ -n $template ]] || die "there is no template minecraft-$2"
	body=$(jq -nc --arg name "$1" --arg template "$template" --arg node "$node" \
		--arg version "$3" --arg image "ghcr.io/pterodactyl/yolks:java_$(java_of "$3")" \
		--argjson memory "$memory" --argjson disk "$disk" \
		'{$name, template_id: $template, node_id: $node, $image,
		  variables: {MINECRAFT_VERSION: $version, EULA: "true"},
		  limits: {memory_bytes: $memory, cpu_percent: 400, disk_bytes: $disk}}')
	reply=$(call 202 POST /servers "$body")
	server=$(jq -r .server.id <<<"$reply")
	job=$(jq -r .job.id <<<"$reply")
}
server_of() { get "/servers/$1"; }
state_of() { server_of "$1" | jq -r .status.state; }
asleep_of() { server_of "$1" | jq -r .asleep; }
port_of() { sql "SELECT port FROM allocations WHERE server_id = '$1' ORDER BY port LIMIT 1"; }

fail_with_console() { # why
	console "$work/tail.jsonl" '' --for 3 &&
		jq -r 'select(.text) | "    \(.source): \(.text)"' "$work/tail.jsonl" | tail -n 30 >&2
	die "$1"
}
comes_up() { # seconds
	local deadline=$((SECONDS + ${1:-900})) state
	while :; do
		state=$(state_of "$server")
		[[ $state != running ]] || return 0
		[[ $state != install_failed && $state != crashed ]] || fail_with_console "the server is $state"
		((SECONDS < deadline)) || fail_with_console "the server is still $state"
		sleep 2
	done
}
make_server() { # name, kind, version; installed and running
	order_server "$@"
	job_succeeds "$job" 900
	comes_up
}
stops() {
	power stop
	wait_server offline 180
}
starts() {
	power start
	comes_up
}

remove_servers() {
	local id name
	get '/servers?limit=100' | jq -r '.items[] | "\(.id) \(.name)"' >"$work/servers"
	while read -r id name; do
		json DELETE "/servers/$id" "{\"name\":\"$name\"}" >/dev/null
	done <"$work/servers"
	no_servers() { [[ $(get '/servers?limit=100' | jq '.items | length') == 0 ]]; }
	wait_for 'the servers to be deleted' 180 no_servers
}

start_node_a() {
	start_daemon
	echo "$daemon_pid" >"$work/daemon.pid"
}
start_panel_again() {
	start_panel
	echo "$panel_pid" >"$work/panel.pid"
}

second_is() { [[ $(get "/admin/nodes/$second" | jq -r .state) == "$1" ]]; }
# A second node with a daemon of its own, made once. Sets `second`.
second_node() {
	local created
	second_env=(env AKAGANE_DOCKER_NETWORK="$run-b" AKAGANE_NAMESPACE="$run-b"
		AKAGANE_CONTAINER_USER="$container_user" AKAGANE_SFTP_LISTEN="127.0.0.1:$((sftp_port + 1))")
	if [[ -f $work/second.id ]]; then
		second=$(<"$work/second.id")
		return
	fi
	created=$(call 201 POST /admin/nodes '{"name":"e2e-second","public_address":"127.0.0.1"}')
	second=$(jq -r .node.id <<<"$created")
	call 201 POST "/admin/nodes/$second/allocations" \
		"{\"ip\":\"127.0.0.1\",\"ports\":\"$((game_port + 10))-$((game_port + 19))\"}" >/dev/null
	jq -r .enrollment.token <<<"$created" | "${second_env[@]}" AKAGANE_DATA_DIR="$work/second" \
		"$akagane" enroll --panel "$panel_address" --token-stdin
	"${second_env[@]}" AKAGANE_DATA_DIR="$work/second" "$akagane" run >>"$work/second.log" 2>&1 &
	echo $! >"$work/second.pid"
	echo "$second" >"$work/second.id"
	wait_for 'the second node to be online' 90 second_is online
}

# The players part, on one version: its layout of player files, and its testdata.
players_on() { # version, testdata folder, players folder, stats folder
	local from=$data/$2 dir before name
	step "players on Paper $1"
	make_server "players-${1//./-}" paper "$1"
	stops
	dir=$(directory)
	property online-mode false
	put_file "/world/$3/$steve.dat" "$from/player.dat"
	put_file "/world/$4/$steve.json" "$from/stats.json"
	put_file /usercache.json "$from/usercache.json"
	for name in ops whitelist banned-players; do
		put_text "/$name.json" '[]'
	done

	get "/servers/$server/players" >"$work/players.json"
	check 'the player with a file is listed' 'Steve true 20 survival minecraft:the_nether' \
		"$(jq -r --arg id "$steve" '.items[] | select(.uuid == $id) |
			"\(.name) \(.health == 20) \(.food) \(.mode) \(.dimension)"' "$work/players.json")"
	check 'nobody is online while off' 0 "$(jq .online "$work/players.json")"
	check 'what the player carries' 'minecraft:diamond_sword,minecraft:cobblestone minecraft:emerald' \
		"$(get "/servers/$server/players/$steve" |
			jq -r '"\([.inventory[].item] | join(",")) \([.ender_chest[].item] | join(","))"')"

	act() { # action, player; the status
		json POST "/servers/$server/players/actions" \
			"{\"action\":\"$1\",\"player\":\"$2\",\"reason\":\"e2e reason\"}"
	}
	names() { jq -r '[.[].name] | sort | join(",")' "$dir/$1.json"; }
	lists() { echo "ops=$(names ops) whitelist=$(names whitelist) banned=$(names banned-players)"; }
	given='ops=Steve whitelist=Alex banned=Herobrine'
	none='ops= whitelist= banned='
	lists_are() { [[ $(lists) == "$1" ]]; }
	set_lists() { # the three actions on Steve, Alex and Herobrine
		check "$1 while $4" 204 "$(act "$1" Steve)"
		check "$2 while $4" 204 "$(act "$2" Alex)"
		check "$3 while $4" 204 "$(act "$3" Herobrine)"
	}
	# Asks the game to do again what the panel did: its answer says whether it has it.
	says() { # command, words of the answer
		console "$work/send.jsonl" '' --send "$1" --until "$2" --timeout 30 || true
		check "the game on '$1'" yes "$(jq -se --arg words "$2" \
			'if any(.[]; .source == "server" and ((.text // "") | test($words))) then "yes" else "no" end' \
			"$work/send.jsonl" | tr -d '"')"
		# What it said instead, when the words are not there.
		grep -qE "$2" "$work/send.jsonl" || jq -r 'select(.text) | "    \(.text)"' "$work/send.jsonl" | tail -n 8
	}

	set_lists op whitelist ban off
	check 'the files of a stopped server' "$given" "$(lists)"
	check 'the reason of the ban' 'e2e reason' "$(jq -r '.[0].reason' "$dir/banned-players.json")"
	check 'a player never seen, while off' 422 "$(act op Nobody_Here)"
	check 'a kick while off' 409 "$(act kick Steve)"

	starts
	says 'op Steve' 'is already an operator|already is an operator'
	says 'whitelist add Alex' 'already whitelisted'
	says 'ban Herobrine' 'already banned'
	check 'the lists after a start' "$given" "$(lists)"
	set_lists deop unwhitelist unban running
	wait_for 'the lists to be emptied' 20 lists_are "$none" || true
	check 'the files of a running server, undone' "$none" "$(lists)"
	set_lists op whitelist ban running
	wait_for 'the lists to be filled' 20 lists_are "$given" || true
	check 'the files of a running server' "$given" "$(lists)"
	check 'turning the whitelist on while running' 204 \
		"$(json PATCH "/servers/$server/players/whitelist" '{"enabled":true}')"
	whitelist_on() { get "/servers/$server/players" | jq -e .whitelist_enabled; }
	wait_for 'the whitelist to be on' 20 whitelist_on || true
	check 'the whitelist is on' true "$(get "/servers/$server/players" | jq .whitelist_enabled)"

	stops
	check 'turning the whitelist off while off' 204 \
		"$(json PATCH "/servers/$server/players/whitelist" '{"enabled":false}')"
	check 'white-list in server.properties' white-list=false "$(grep '^white-list=' "$dir/server.properties")"
	set_lists deop unwhitelist unban off
	check 'the files of a stopped server, undone' "$none" "$(lists)"
	starts
	says 'deop Steve' 'is not an operator'
	says 'whitelist remove Alex' 'not whitelisted'
	says 'pardon Herobrine' "isn't banned"
	stops
}
part_players() {
	players_on "$old" java1211 playerdata stats
	remove_servers
	players_on "$new" java26 players/data players/stats
}

worlds_of() { get "/servers/$server/worlds"; }
near() { # what, expected bytes, got bytes: within a tenth
	local low=$(($2 * 9 / 10)) high=$(($2 * 11 / 10 + 1048576))
	if (($3 >= low && $3 <= high)); then
		echo "ok: $1 (expected about $2, got $3)"
	else
		echo "FAIL: $1: expected about $2, got $3" | tee -a "$work/failures" >&2
	fi
}
in_trash() { get "/servers/$server/trash" | jq -r '[.items[].path] | sort | join(" ")'; }
restore_all() {
	json POST "/servers/$server/trash/restore" \
		"$(get "/servers/$server/trash" | jq -c '{ids: [.items[].id]}')"
}
part_worlds() {
	local dir world before reply id
	step "worlds on Paper $new"
	make_server worlds-new paper "$new"
	stops
	check "the worlds of $new" world "$(worlds_of | jq -r '[.[].name] | join(" ")')"
	check "the dimensions of $new" 'minecraft:overworld minecraft:the_end minecraft:the_nether' \
		"$(worlds_of | jq -r '[.[0].dimensions[].id] | sort | join(" ")')"
	check "each dimension of $new has a size" true "$(worlds_of | jq '.[0].dimensions | all(.size_bytes > 0)')"
	near "the size of the world of $new" "$(du -sb "$(directory)/world" | cut -f1)" \
		"$(worlds_of | jq '.[0].size_bytes')"
	remove_servers

	step "worlds on Paper $old"
	make_server worlds paper "$old"
	dir=$(directory)
	check 'use while running' 409 "$(json POST "/servers/$server/worlds/use" '{"name":"world"}')"
	check 'reset while running' 409 \
		"$(json POST "/servers/$server/worlds/reset" '{"path":"/world","name":"world"}')"
	stops
	world=$(worlds_of)
	check 'the worlds' 'world true' "$(jq -r '.[] | "\(.name) \(.current)"' <<<"$world")"
	check 'the dimensions' 'minecraft:overworld minecraft:the_end minecraft:the_nether' \
		"$(jq -r '[.[0].dimensions[].id] | sort | join(" ")' <<<"$world")"
	check 'each dimension has a size' true "$(jq '.[0].dimensions | all(.size_bytes > 0)' <<<"$world")"
	near 'the size of the world' \
		"$(du -sbc "$dir/world" "$dir/world_nether" "$dir/world_the_end" | tail -n 1 | cut -f1)" \
		"$(jq '.[0].size_bytes' <<<"$world")"
	check 'the version of the world' "$old" "$(jq -r '.[0].version' <<<"$world")"

	cp -a "$dir/world" "$dir/second"
	rm -f "$dir/second/session.lock" "$dir/second/uid.dat"
	check 'using another world' 204 "$(json POST "/servers/$server/worlds/use" '{"name":"second"}')"
	check 'level-name' level-name=second "$(grep '^level-name=' "$dir/server.properties")"
	before=$(stat -c %Y "$dir/second/level.dat")
	sleep 2
	starts
	stops
	check 'the game saved the other world' yes \
		"$( (($(stat -c %Y "$dir/second/level.dat") > before)) && echo yes || echo no)"
	check 'the current world' second "$(worlds_of | jq -r '.[] | select(.current) | .name')"
	check 'back to the first world' 204 "$(json POST "/servers/$server/worlds/use" '{"name":"world"}')"

	before=$(digest "$dir" world world_nether world_the_end)
	check 'reset with the wrong name' 422 \
		"$(json POST "/servers/$server/worlds/reset" '{"path":"/world","name":"other"}')"
	check 'reset of what is no world' 422 \
		"$(json POST "/servers/$server/worlds/reset" '{"path":"/plugins","name":"plugins"}')"
	check 'reset of the Nether' 204 "$(json POST "/servers/$server/worlds/reset" \
		'{"path":"/world","dimension":"minecraft:the_nether","name":"world"}')"
	check 'only the Nether is in the trash' /world_nether "$(in_trash)"
	check 'restoring it' 204 "$(restore_all)"
	check 'the world after that' "$before" "$(digest "$dir" world world_nether world_the_end)"
	check 'reset of the world' 204 \
		"$(json POST "/servers/$server/worlds/reset" '{"path":"/world","name":"world"}')"
	check 'the world and its dimensions are in the trash' '/world /world_nether /world_the_end' "$(in_trash)"
	check 'the worlds left' second "$(worlds_of | jq -r '[.[].name] | join(" ")')"
	check 'restoring the world' 204 "$(restore_all)"
	check 'the restored world' "$before" "$(digest "$dir" world world_nether world_the_end)"

	python3 - "$dir/world" "$work/map.zip" "$work/none.zip" <<-'PY'
		import os, sys, zipfile
		world, packed, none = sys.argv[1:]
		with zipfile.ZipFile(packed, "w") as pack:
		    for folder, _, files in os.walk(world):
		        for name in files:
		            path = os.path.join(folder, name)
		            pack.write(path, os.path.join("Some Map", os.path.relpath(path, world)))
		with zipfile.ZipFile(none, "w") as pack:
		    pack.writestr("Some Map/readme.txt", "no world here\n")
	PY
	put_file /map.zip "$work/map.zip"
	put_file /none.zip "$work/none.zip"
	import() { # archive, name; the status
		json POST "/servers/$server/worlds/import" "{\"path\":\"/$1\",\"name\":\"$2\"}"
	}
	check 'importing under a taken name' 409 "$(import map.zip world)"
	check 'importing an archive' 202 "$(import map.zip imported)"
	id=$(jq -r .job.id "$work/reply")
	wait_job "$id" 120
	check 'the import job' succeeded "$(get "/jobs/$id" | jq -r .status)"
	check 'the imported world is the one packed' "$(digest "$dir/world")" "$(digest "$dir/imported")"
	check 'it is listed' 'imported second world' "$(worlds_of | jq -r '[.[].name] | sort | join(" ")')"
	check 'importing an archive without a world' 202 "$(import none.zip nothing)"
	id=$(jq -r .job.id "$work/reply")
	wait_job "$id" 120
	check 'that job' failed "$(get "/jobs/$id" | jq -r .status)"
	has 'it says why' 'no level.dat' "$(get "/jobs/$id" | jq -r .error)"
	check 'nothing is left of it' '' "$(cd "$dir" && ls -d nothing .import-* 2>/dev/null || true)"
}

# Changes one value through the form and compares every other byte.
change_config() { # path, jq filter that picks one entry of the form
	local path=$1 entry key value new status tag file
	file=$(directory)/$path
	status=$(request GET "/servers/$server/config/file?path=$(encoded "/$path")")
	check "$path as a form" 200 "$status"
	[[ $status == 200 ]] || return 0
	tag=$(sed -n 's/^etag: //ip' "$work/headers" | tr -d '\r')
	entry=$(jq -c "first(.entries[] | select(.managed | not) | $2)" "$work/reply")
	[[ -n $entry ]] || die "$path has no entry for $2"
	key=$(jq -c .key <<<"$entry")
	value=$(jq -r .value <<<"$entry")
	new=$(jq -c '.value | if type == "number" then . + 1 elif type == "boolean" then not
		else . + " e2e" end' <<<"$entry")
	cp "$file" "$work/before.config"
	patch_config() { # tag
		request PATCH "/servers/$server/config/file?path=$(encoded "/$path")" \
			-H 'content-type: application/json' -H "if-match: $1" \
			--data-binary "{\"changes\":[{\"key\":$key,\"value\":$new}]}"
	}
	check "changing $key in $path" 200 "$(patch_config "$tag")"
	check "every other byte of $path" same "$(python3 - "$work/before.config" "$file" "$value" \
		"$(jq -r . <<<"$new")" <<-'PY'
			import sys
			before, after = (open(path, "rb").read().splitlines(True) for path in sys.argv[1:3])
			old, new = (text.encode() for text in sys.argv[3:5])
			changed = [(a, b) for a, b in zip(before, after) if a != b]
			alike = len(before) == len(after) and len(changed) == 1
			alike = alike and any(
			    changed[0][0][:at] + new + changed[0][0][at + len(old) :] == changed[0][1]
			    for at in range(len(changed[0][0])) if changed[0][0].startswith(old, at))
			print("same" if alike else f"other: {changed[:3]} {len(before)} {len(after)} lines")
		PY
	)"
	cp "$file" "$work/after.config"
	check "a stale If-Match for $path" '409 file_changed' "$(patch_config "$tag") $(code_of_reply)"
	check "$path after that" "$(sha256sum <"$work/after.config")" "$(sha256sum <"$file")"
}
part_config() {
	step "config on Paper $old"
	make_server config-paper paper "$old"
	stops
	put_file /plugins/e2e/settings.toml "$data/config/forge-server.toml"
	put_file /config/crlf.properties "$data/config/crlf.properties"
	change_config server.properties 'select(.key == ["motd"])'
	change_config spigot.yml 'select(.kind == "number" and (.value | . == floor))'
	change_config config/paper-global.yml 'select(.kind == "boolean")'
	change_config plugins/e2e/settings.toml 'select(.kind == "boolean")'
	change_config config/crlf.properties 'select(.kind == "number" or .kind == "boolean")'
	starts
	check 'the game starts with the changed files, and keeps the motd' 'A Minecraft Server e2e' \
		"$(python3 tools/e2e-game/mc.py ping "$(port_of "$server")" | jq -r '.description | if type == "string" then . else .text end')"
	remove_servers

	step "config on NeoForge $old"
	make_server config-neo neoforge "$old"
	stops
	put_file /config/e2e.yml "$data/config/bukkit.yml"
	change_config server.properties 'select(.key == ["motd"])'
	change_config config/fml.toml 'select(.kind == "boolean")'
	change_config config/neoforge-server.toml 'select(.kind == "boolean")'
	change_config config/e2e.yml 'select(.kind == "boolean")'
	starts
}

part_crash() {
	local dir build jar list path report
	step "a crash on Paper $old"
	make_server crash paper "$old"
	stops
	dir=$(directory)
	build=$work/plugin
	mkdir -p "$build/out"
	cat >"$build/Crash.java" <<-'JAVA'
		package e2e.crash;

		import org.bukkit.plugin.java.JavaPlugin;

		public final class Crash extends JavaPlugin {
		    @Override
		    public void onEnable() {
		        try {
		            Object server = getServer().getClass().getMethod("getServer").invoke(getServer());
		            server.getClass().getMethod("addTickable", Runnable.class).invoke(server, new Boom());
		        } catch (ReflectiveOperationException e) {
		            throw new IllegalStateException(e);
		        }
		    }
		}

		final class Boom implements Runnable {
		    private int ticks;

		    @Override
		    public void run() {
		        if (++ticks > 60) {
		            throw new IllegalStateException("e2e crash");
		        }
		    }
		}
	JAVA
	printf "name: E2ECrash\nversion: '1'\nmain: e2e.crash.Crash\napi-version: '1.21'\n" >"$build/out/plugin.yml"
	docker run --rm --name "$run-probe" --user 0 --entrypoint sh -v "$build:/build" \
		-v "$dir/libraries:/libraries:ro" ghcr.io/pterodactyl/yolks:java_21 -c \
		'cd /build && javac -cp "$(find /libraries -name "*.jar" | tr "\n" :)" -d out Crash.java &&
		 jar cf e2e-crash.jar -C out .'
	put_file /plugins/e2e-crash.jar "$build/e2e-crash.jar"
	power start
	# Minecraft ends with status 0 after such a crash, which the node takes for a stop of the
	# server's own: it says `offline` then, and `crashed` for any other status.
	ended() { [[ $(state_of "$server") == @(offline|crashed) ]]; }
	wait_for 'the server to end' 300 ended
	echo "  it ended as $(state_of "$server"), status $(server_of "$server" | jq .status.exit_code)"
	# The node would start a crashed one again by itself.
	[[ $(state_of "$server") != crashed ]] || power stop
	get "/servers/$server/crashes" >"$work/crashes.json"
	path=$(jq -r '.[0].path // empty' "$work/crashes.json")
	has 'a crash report is listed' /crash-reports/ "$path"
	check 'with a description' yes \
		"$(jq -r 'if (.[0].description // "") == "" then "no" else "yes" end' "$work/crashes.json")"
	report=$(get "/servers/$server/crashes/report?path=$(encoded "$path")")
	has 'the exception' 'IllegalStateException: e2e crash' "$(jq -r .exception <<<"$report")"
	has 'the suspects' plugins/e2e-crash.jar "$(jq -c '[.suspects[] | {name, file, why}]' <<<"$report")"
	list=$(get "/servers/$server/logs" | jq -r '[.[].path] | join(" ")')
	has 'the list of logs' /logs/latest.log "$list"
	check 'sharing what is no log is refused' 422 \
		"$(json POST "/servers/$server/logs/share" '{"path":"/server.properties"}')"
}

part_icon() {
	local dir port
	step "the icon on Paper $old"
	make_server icon paper "$old"
	dir=$(directory)
	port=$(port_of "$server")
	python3 tools/e2e-game/mc.py png 64 "$work/icon.png"
	python3 tools/e2e-game/mc.py png 32 "$work/small.png"
	head -c 300000 /dev/urandom >"$work/large.png"
	icon() { # file; the status
		request PUT "/servers/$server/icon" -H 'content-type: image/png' --data-binary "@$1"
	}
	check 'no icon yet' 404 "$(request GET "/servers/$server/icon")"
	check 'an icon of the wrong size' 422 "$(icon "$work/small.png")"
	check 'an icon that is too large' 413 "$(icon "$work/large.png")"
	check 'putting an icon' 204 "$(icon "$work/icon.png")"
	check 'reading it' 200 "$(request GET "/servers/$server/icon")"
	check 'it is a PNG of 64 by 64' '89504e470d0a1a0a 00000040 00000040' \
		"$(head -c 8 "$work/reply" | od -An -tx1 | tr -d ' \n') $(dd if="$work/reply" bs=1 skip=16 count=4 2>/dev/null | od -An -tx1 | tr -d ' \n') $(dd if="$work/reply" bs=1 skip=20 count=4 2>/dev/null | od -An -tx1 | tr -d ' \n')"
	stops
	starts
	has 'the server list shows it after a restart' data:image/png \
		"$(python3 tools/e2e-game/mc.py ping "$port" | jq -r '.favicon // "no favicon"' | head -c 40)"
	check 'removing it' 204 "$(request DELETE "/servers/$server/icon")"
	check 'it is gone' 404 "$(request GET "/servers/$server/icon")"
	check 'the file is gone' no "$([[ -e $dir/server-icon.png ]] && echo yes || echo no)"
}

asleep_is() { [[ $(asleep_of "$1") == "$2" ]]; }
# Has each of these running servers sleep after five minutes, and waits until all do.
fall_asleep() { # servers
	local id
	for id; do
		check 'sleeping after 5 minutes is set' 200 "$(json PUT "/servers/$id/sleep" '{"after_minutes":5}')"
	done
	for id; do
		wait_for 'the server to fall asleep' 600 asleep_is "$id" true
		check 'a server that nobody plays on' 'offline true' \
			"$(state_of "$id") $(asleep_of "$id")"
	done
}
asked() { python3 tools/e2e-game/mc.py ping "$1" 2>/dev/null | jq -r .version.name || echo 'no answer'; }
join() { python3 tools/e2e-game/mc.py login "$1" "$2" 2>&1 || true; }
running_containers() { containers --filter status=running --filter "label=$server_label=$1" | wc -l; }
part_sleep() {
	local first other port other_port
	step "sleep on Paper $old, which takes more than five minutes"
	order_server sleep-wakes paper "$old"
	first=$server
	local first_job=$job
	order_server sleep-stopped paper "$old"
	other=$server
	job_succeeds "$first_job" 900
	job_succeeds "$job" 900
	server=$first
	comes_up
	stops
	property online-mode false
	property white-list true
	put_text /whitelist.json "[{\"uuid\":\"$steve\",\"name\":\"Steve\"},{\"uuid\":\"f84c6a79-0a4e-45e0-879b-cd49ebd4c4e2\",\"name\":\"Herobrine\"}]"
	put_file /banned-players.json "$data/java1211/banned-players.json"
	starts
	server=$other
	comes_up
	port=$(port_of "$first")
	other_port=$(port_of "$other")
	check 'sleeping after 4 minutes' 422 "$(json PUT "/servers/$first/sleep" '{"after_minutes":4}')"
	fall_asleep "$first" "$other"
	check 'no container runs' 0 "$(containers --filter status=running | wc -l)"
	check 'the server list ping' Asleep "$(asked "$port")"
	sleep 15
	check 'asleep after the ping' true "$(asleep_of "$first")"
	has 'a name that is not on the whitelist' 'cannot wake' "$(join "$port" Alex)"
	has 'a banned name' 'cannot wake' "$(join "$port" Herobrine)"
	sleep 10
	check 'asleep after those' 'true 0' "$(asleep_of "$first") $(containers --filter status=running | wc -l)"

	stop_process "$(<"$work/daemon.pid")"
	daemon_pid=
	start_node_a
	sleep 10
	check 'asleep after a restart of the daemon' 'offline true' "$(state_of "$first") $(asleep_of "$first")"
	check 'the ping after it' Asleep "$(asked "$port")"
	stop_process "$(<"$work/panel.pid")"
	panel_pid=
	start_panel_again
	wait_for 'the node to reconnect' 90 node_state_is online
	sleep 10
	check 'asleep after a restart of the panel' 'offline true' "$(state_of "$first") $(asleep_of "$first")"
	check 'the ping after that' Asleep "$(asked "$port")"

	server=$other
	power stop
	wait_for 'the stopped server to be awake' 30 asleep_is "$other" false
	check 'stopping while asleep' 'offline false' "$(state_of "$other") $(asleep_of "$other")"
	check 'nothing answers for it' 'no answer' "$(asked "$other_port")"

	server=$first
	has 'a name on the whitelist' 'is starting' "$(join "$port" Steve)"
	wait_server running 300
	check 'it woke' 'running false' "$(state_of "$first") $(asleep_of "$first")"
}

part_trash() {
	local dir id used limit name=trash backup
	step "the trash on Paper $old"
	make_server "$name" paper "$old"
	stops
	dir=$(directory)
	delete() { # paths as JSON, permanent
		json POST "/servers/$server/files/delete" "{\"paths\":$1,\"permanent\":${2:-false}}"
	}
	trash() { get "/servers/$server/trash"; }
	put_text /notes/one.txt one
	put_text /notes/two.txt two
	check 'deleting two files' 204 "$(delete '["/notes/one.txt","/notes/two.txt"]')"
	check 'they are listed' '/notes/one.txt /notes/two.txt' "$(in_trash)"
	check 'with their sizes, for 7 days' '3 3 7' \
		"$(trash | jq -r '"\([.items[].size_bytes] | join(" ")) \(.keep_days)"')"
	id=$(trash | jq -r '.items[] | select(.path == "/notes/one.txt") | .id')
	put_text /notes/one.txt other
	check 'restoring over a file that is there' '409 file_exists' \
		"$(json POST "/servers/$server/trash/restore" "{\"ids\":[\"$id\"]}") $(code_of_reply)"
	check 'the file that is there stays' other "$(cat "$dir/notes/one.txt")"
	rm "$dir/notes/one.txt"
	check 'restoring it' 204 "$(json POST "/servers/$server/trash/restore" "{\"ids\":[\"$id\"]}")"
	check 'it is back' one "$(cat "$dir/notes/one.txt")"
	check 'emptying one item' 204 \
		"$(json POST "/servers/$server/trash/empty" "$(trash | jq -c '{ids: [.items[].id]}')")"
	check 'the trash' '' "$(in_trash)"
	check 'delete for good' 204 "$(delete '["/notes/one.txt"]' true)"
	check 'it is not in the trash' '' "$(in_trash)"
	check 'it is gone' no "$([[ -e $dir/notes/one.txt ]] && echo yes || echo no)"
	put_text /notes/three.txt three
	check 'deleting a third' 204 "$(delete '["/notes"]')"
	check 'emptying all' 204 "$(json POST "/servers/$server/trash/empty" '{"ids":null}')"
	check 'the trash after that' '' "$(in_trash)"

	head -c $((200 * 1024 * 1024)) /dev/urandom >"$work/big"
	used=$(du -sb "$dir" | cut -f1)
	limit=$((used + 300 * 1024 * 1024))
	check 'a smaller disk limit' 200 "$(json PATCH "/admin/servers/$server" \
		"{\"limits\":{\"memory_bytes\":$memory,\"cpu_percent\":400,\"disk_bytes\":$limit}}")"
	sleep 5
	check 'a 200 MB file fits' 204 "$(upload /big.bin "$work/big")"
	check 'it goes to the trash' 204 "$(delete '["/big.bin"]')"
	sleep 5
	check 'a second one does not fit while it is there' '507 disk_full' \
		"$(upload /big2.bin "$work/big") $(code_of_reply)"
	check 'emptying the trash' 204 "$(json POST "/servers/$server/trash/empty" '{"ids":null}')"
	sleep 5
	check 'now it fits' 204 "$(upload /big2.bin "$work/big")"
	check 'removing it' 204 "$(delete '["/big2.bin"]' true)"

	put_text /keep.txt keep
	backup=$(call 202 POST "/servers/$server/backups" '{"name":"e2e"}')
	job_succeeds "$(jq -r .job.id <<<"$backup")" 300
	check 'deleting after the backup' 204 "$(delete '["/keep.txt"]')"
	job_succeeds "$(call 202 POST "/servers/$server/backups/$(jq -r .backup.id <<<"$backup")/restore" \
		"{\"name\":\"$name\"}" | jq -r .job.id)" 300
	check 'the restore brought the file back' keep "$(cat "$dir/keep.txt")"
	check 'the trash is kept over a restore' /keep.txt "$(in_trash)"
}

job_moves() { # job: running with some progress, or already over
	get "/jobs/$1" | jq -e '(.progress // 0) > 0 or .status == "succeeded" or .status == "failed"'
}
tree_of() { # data directory, server: every file with its hash
	hashes "$1/servers/$2"
}
trace_of() { find "$work/daemon" "$work/second" -path "*$1*" 2>/dev/null | head -n 5; }
part_clone() {
	local source before reply copy job where target name
	step "clone on Paper $old"
	second_node
	make_server clone-source paper "$old"
	source=$server
	stops
	before=$(tree_of "$work/daemon" "$source")
	for where in same:"$node":daemon other:"$second":second; do
		IFS=: read -r name target dir <<<"$where"
		reply=$(call 202 POST "/servers/$source/clone" "{\"name\":\"clone-$name\",\"node_id\":\"$target\"}")
		copy=$(jq -r .server.id <<<"$reply")
		job_succeeds "$(jq -r .job.id <<<"$reply")" 600
		check "every file of the clone on the $name node" "$(sha256sum <<<"$before")" \
			"$(sha256sum <<<"$(tree_of "$work/$dir" "$copy")")"
		diff <(echo "$before") <(tree_of "$work/$dir" "$copy") | head -n 10 || true
		check "the source after it" "$(sha256sum <<<"$before")" \
			"$(sha256sum <<<"$(tree_of "$work/daemon" "$source")")"
		check 'the clone is not started' offline "$(state_of "$copy")"
		check 'it is on the node asked for' "$target" "$(server_of "$copy" | jq -r .node.id)"
		check 'it has ports of its own' yes \
			"$([[ $(port_of "$copy") != "$(port_of "$source")" ]] && echo yes || echo no)"
		server=$copy
		starts
		stops
		ok "the clone on the $name node starts"
		check 'deleting the clone' 202 "$(json DELETE "/servers/$copy" "{\"name\":\"clone-$name\"}")"
		job_succeeds "$(jq -r .job.id "$work/reply")" 120
		server=$source
	done

	head -c $((1536 * 1024 * 1024)) /dev/urandom >"$(directory)/ballast.bin"
	chown "$container_user" "$(directory)/ballast.bin"
	before=$(tree_of "$work/daemon" "$source")
	reply=$(call 202 POST "/servers/$source/clone" "{\"name\":\"clone-cancel\",\"node_id\":\"$second\"}")
	copy=$(jq -r .server.id <<<"$reply")
	job=$(jq -r .job.id <<<"$reply")
	wait_for 'the copy to be under way' 300 job_moves "$job"
	check 'cancelled in the middle' running "$(get "/jobs/$job" | jq -r .status)"
	check 'deleting the new server cancels' 202 \
		"$(json DELETE "/servers/$copy" '{"name":"clone-cancel"}')"
	gone() { [[ $(request GET "/servers/$copy") == 404 ]]; }
	wait_for 'the new server to be gone' 180 gone
	nothing_left_over() { [[ $(sql 'SELECT count(*) FROM node_leftovers') == 0 && -z $(trace_of "$copy") ]]; }
	wait_for 'what it left to be removed' 180 nothing_left_over || true
	check 'nothing of the cancelled clone is left' '' "$(trace_of "$copy")"
	check 'nothing waits to be removed' 0 "$(sql 'SELECT count(*) FROM node_leftovers')"
	check 'the source is unchanged' "$(sha256sum <<<"$before")" \
		"$(sha256sum <<<"$(tree_of "$work/daemon" "$source")")"
	rm "$(directory)/ballast.bin"
	starts
	ok 'the source starts after the cancelled clone'
}

part_import() {
	local from dir fingerprint before password reply job invite token admin_cookie user_password body
	step "import over SFTP into Paper $old"
	pull "$sftp_image"
	from=$work/source
	mkdir -p "$from/sub/world" "$from/sub/plugins"
	echo 'motd=from the source' >"$from/sub/server.properties"
	head -c 3000000 /dev/urandom >"$from/sub/world/level.dat"
	echo 'a plugin' >"$from/sub/plugins/a b ü.txt"
	echo 'at the top' >"$from/top.txt"
	chmod -R a+rwX "$from"
	password=$(head -c 18 /dev/urandom | base64 | tr '+/' 'ab')
	docker run -d --name "$run-source" -p "127.0.0.1:$source_port:22" -v "$from:/home/kg/data" \
		"$sftp_image" "kg:$password:1001" >/dev/null
	source_up() { docker logs "$run-source" 2>&1 | grep -q 'Server listening'; }
	wait_for 'the SFTP source' 60 source_up

	make_server import paper "$old"
	stops
	dir=$(directory)
	check_key() { # host; the status
		json POST "/servers/$server/import/check" "{\"host\":\"$1\",\"port\":$source_port}"
	}
	import_body() { # fingerprint, directory
		jq -nc --arg password "$password" --arg fingerprint "$1" --arg directory "$2" \
			--argjson port "$source_port" \
			'{host: "127.0.0.1", $port, username: "kg", $password, $directory, $fingerprint, name: "import"}'
	}
	import() { # fingerprint, directory; sets `job`
		job=$(call 202 POST "/servers/$server/import" "$(import_body "$1" "$2")" | jq -r .job.id)
		wait_job "$job" 600
	}
	outcome() { get "/jobs/$job" | jq -r .status; }
	why() { get "/jobs/$job" | jq -r .error; }
	sign_ins() { docker logs "$run-source" 2>&1 | grep -c 'password for kg' || true; }

	check 'an admin may ask a private host for its key' 200 "$(check_key 127.0.0.1)"
	fingerprint=$(jq -r .fingerprint "$work/reply")
	has 'the fingerprint' SHA256: "$fingerprint"
	before=$(digest "$dir")
	import "SHA256:$(head -c 32 /dev/urandom | base64 | tr -d =)" /
	check 'a wrong fingerprint' failed "$(outcome)"
	has 'it says why' 'host key' "$(why)"
	check 'the password was not sent' 0 "$(sign_ins)"
	check 'the files are as they were' "$before" "$(digest "$dir")"

	# An owner who is no admin.
	invite=$(call 201 POST /admin/invites '{"email":"e2e-owner@example.test","is_admin":false}')
	token=$(jq -r '.link.url | split("#")[1]' <<<"$invite")
	user_password=$(head -c 18 /dev/urandom | base64)
	admin_cookie=$cookie
	cookie=
	body=$(jq -nc --arg token "$token" --arg password "$user_password" \
		'{$token, username: "e2e-owner", $password}')
	call 200 POST /auth/invite/accept "$body" >/dev/null
	cookie=$(sign_in e2e-owner "$user_password")
	local owner_cookie=$cookie owner
	owner=$(get /auth/session | jq -r .user.id)
	cookie=$admin_cookie
	check 'giving the server to a user' 200 "$(json PATCH "/admin/servers/$server" "{\"owner_id\":\"$owner\"}")"
	cookie=$owner_cookie
	check 'an owner who is no admin, a private address' 422 "$(check_key 127.0.0.1)"
	has 'it says why' 'public address' "$(cat "$work/reply")"
	check 'the same by name' 422 "$(check_key localhost)"
	import "$fingerprint" /
	check 'an import from a private address by that owner' failed "$(outcome)"
	has 'it says why' 'public address' "$(why)"
	check 'the files are as they were' "$before" "$(digest "$dir")"
	cookie=$admin_cookie

	import "$fingerprint" /
	check 'an admin imports /' succeeded "$(outcome)"
	check 'the files are those of the source' "$(digest "$from")" "$(digest "$dir/data")"
	check 'and nothing else' data "$(ls -A "$dir")"
	check 'the source was not changed' 'at the top' "$(cat "$from/top.txt")"
	import "$fingerprint" /data/sub
	check 'an import of a subdirectory' succeeded "$(outcome)"
	check 'its files are the server'"'"'s' "$(digest "$from/sub")" "$(digest "$dir")"

	before=$(digest "$dir")
	head -c $((1536 * 1024 * 1024)) /dev/urandom >"$from/sub/zz-ballast.bin"
	chmod a+r "$from/sub/zz-ballast.bin"
	job=$(call 202 POST "/servers/$server/import" "$(import_body "$fingerprint" /data/sub)" | jq -r .job.id)
	wait_for 'the import to be under way' 300 job_moves "$job"
	check 'the source dies in the middle' running "$(outcome)"
	docker kill "$run-source" >/dev/null
	wait_job "$job" 300
	check 'that import' failed "$(outcome)"
	echo "  it said: $(why)"
	check 'the old files are all there, and no others' "$before" "$(digest "$dir")"
	check 'nothing is left in the staging area' '' \
		"$(find "$work/daemon/servers/.staging" -type f 2>/dev/null | head -n 3)"
	check 'the password is in no log' 0 "$(cat "$work/panel.log" "$work/daemon.log" | grep -cF "$password" || true)"
	# Every row of every table, as text. A pg_dump would have to match the server's version.
	local rows
	rows=$(sql "SELECT query_to_xml(format('SELECT * FROM %I', tablename), true, false, '')
		FROM pg_tables WHERE schemaname = 'public'")
	has 'the tables were read' e2e-owner@example.test "$(grep -om1 e2e-owner@example.test <<<"$rows" || true)"
	check 'the password is not stored' 0 "$(grep -cF "$password" <<<"$rows" || true)"
}

change_over() { # server, change
	get "/servers/$1/changes" |
		jq -e --arg id "$2" '.[] | select(.id == $id)
			| .status | . == "succeeded" or . == "failed" or . == "rolled_back"'
}
part_change() {
	local changed cloned moved id job reply first_job second_job
	step "a change, a clone and a move of sleeping servers on Paper $old"
	second_node
	order_server asleep-change paper "$old"
	changed=$server
	first_job=$job
	order_server asleep-clone paper "$old"
	cloned=$server
	second_job=$job
	order_server asleep-move paper "$old"
	moved=$server
	job_succeeds "$first_job" 900
	job_succeeds "$second_job" 900
	job_succeeds "$job" 900
	for id in "$changed" "$cloned" "$moved"; do
		server=$id
		comes_up
	done
	fall_asleep "$changed" "$cloned" "$moved"

	server=$changed
	reply=$(call 202 POST "/servers/$changed/software" \
		"{\"kind\":\"purpur\",\"version\":\"$old\",\"accept_eula\":true,\"start\":false}")
	id=$(jq -r .id <<<"$reply")
	wait_for 'the change to end' 1200 change_over "$changed" "$id"
	check 'a change of a sleeping server' succeeded \
		"$(get "/servers/$changed/changes" | jq -r --arg id "$id" '.[] | select(.id == $id) | .status')"
	check 'it was started again' 'running false' "$(state_of "$changed") $(asleep_of "$changed")"
	check 'with the new software' purpur "$(get "/servers/$changed/software" | jq -r .kind)"
	stops

	reply=$(call 202 POST "/servers/$cloned/clone" '{"name":"asleep-cloned"}')
	job_succeeds "$(jq -r .job.id <<<"$reply")" 600
	sleep 10
	check 'the source of a clone' 'offline false' "$(state_of "$cloned") $(asleep_of "$cloned")"
	check 'the clone' 'offline false' \
		"$(state_of "$(jq -r .server.id <<<"$reply")") $(asleep_of "$(jq -r .server.id <<<"$reply")")"
	check 'nothing answers for the source' 'no answer' "$(asked "$(port_of "$cloned")")"

	job_succeeds "$(call 202 POST "/servers/$moved/move" "{\"node_id\":\"$second\"}" | jq -r .job.id)" 600
	sleep 10
	check 'a moved server' "$second offline false" \
		"$(server_of "$moved" | jq -r .node.id) $(state_of "$moved") $(asleep_of "$moved")"
	check 'nothing answers for it' 'no answer' "$(asked "$(port_of "$moved")")"
}

part_bulk() {
	local ids=() jobs=() id body nodes servers backup size
	step "bulk actions and the overview, on three Paper $old"
	for id in 1 2 3; do
		order_server "bulk-$id" paper "$old"
		ids+=("$server")
		jobs+=("$job")
	done
	for id in 0 1 2; do
		job_succeeds "${jobs[id]}" 900
		server=${ids[id]}
		comes_up
	done
	body() { # action, command
		jq -nc --arg action "$1" --arg command "${2:-}" \
			'{server_ids: $ARGS.positional, $action} + if $command == "" then {} else {$command} end' \
			--args "${ids[@]}"
	}
	bulk() { # action, command: how many went well
		call 200 POST /servers/bulk "$(body "$@")" | jq '[.[] | select(.ok)] | length'
	}
	all_are() { local id; for id in "${ids[@]}"; do [[ $(state_of "$id") == "$1" ]] || return 1; done; }
	states() { local id; for id in "${ids[@]}"; do state_of "$id"; done | xargs; }

	check 'a command to all three' 3 "$(bulk command 'say e2e bulk')"
	check 'bulk stop' 3 "$(bulk stop)"
	wait_for 'all three to stop' 180 all_are offline
	check 'after it' 'offline offline offline' "$(states)"
	check 'bulk start' 3 "$(bulk start)"
	wait_for 'all three to start' 300 all_are running
	check 'after it' 'running running running' "$(states)"
	check 'a server that does not exist among them' 'true false not_found' \
		"$(call 200 POST /servers/bulk "{\"server_ids\":[\"${ids[0]}\",\"$(cat /proc/sys/kernel/random/uuid)\"],\"action\":\"command\",\"command\":\"list\"}" |
			jq -r '"\(.[0].ok) \(.[1].ok) \(.[1].problem.code)"')"

	server=${ids[2]}
	stops
	backup=$(call 202 POST "/servers/$server/backups" '{"name":"e2e"}')
	job_succeeds "$(jq -r .job.id <<<"$backup")" 300
	size=$(get "/servers/$server/backups" | jq '[.items[].size_bytes] | add')
	get /admin/overview >"$work/overview.json"
	says() { jq -c "$1" "$work/overview.json"; }
	check 'servers in the overview' '{"total":3,"running":2,"offline":1,"crashed":0,"asleep":0,"suspended":0,"unknown":0}' \
		"$(says '.servers | {total, running, offline, crashed, asleep, suspended, unknown}')"
	check 'users' "$(get '/admin/users?limit=1' | jq .total)" "$(says .users)"
	nodes=$(get '/admin/nodes?limit=100')
	check 'nodes' "$(jq -c '{total: (.items | length), online: ([.items[] | select(.state == "online")] | length)}' <<<"$nodes")" \
		"$(says '.nodes | {total, online}')"
	check 'databases' 0 "$(says .databases)"
	check 'backups' "{\"count\":1,\"size_bytes\":$size}" "$(says '.backups | {count, size_bytes}')"
	check 'ports' "$(sql 'SELECT count(server_id), count(*) FROM (SELECT DISTINCT node_id, ip, port, server_id FROM allocations) p' | tr '|' ' ')" \
		"$(says '.ports | "\(.used) \(.total)"' | tr -d '"')"
	check 'this node: servers and memory promised' "3 $((3 * memory)) $((3 * disk))" \
		"$(says ".per_node[] | select(.id == \"$node\") | \"\(.servers) \(.memory.allocated) \(.disk.allocated)\"" | tr -d '"')"
	check 'this node reports what it uses' yes \
		"$(says ".per_node[] | select(.id == \"$node\") | if .memory.used > 0 and .memory.total > 0 and .disk.used > 0 then \"yes\" else . end" | tr -d '"')"
}

step 'build'
tools/trim-target.sh
cargo build --locked -p kurogane -p akagane
target=$(realpath -m "${CARGO_TARGET_DIR:-target}")
kurogane=$target/debug/kurogane
akagane=$target/debug/akagane
for image in ghcr.io/pterodactyl/yolks:java_21 ghcr.io/pterodactyl/yolks:java_25; do
	pull "$image"
done

step 'a panel, a node and its daemon'
! curl -s -m 2 "$url/api/v1/health" >/dev/null || die "something already answers on port $http_port"
psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -qc "CREATE DATABASE $database"
database_made=yes
password=$(head -c 18 /dev/urandom | base64)
printf '%s\n' "$password" | DATABASE_URL=$database_url "$kurogane" admin create \
	--username e2e-admin --email e2e-admin@example.test --password-stdin >/dev/null
start_panel_again
cookie=$(sign_in e2e-admin "$password")
[[ -n $cookie ]] || die 'signing in gave no cookie'
set_up_two_factor "$password"
created=$(call 201 POST /admin/nodes '{"name":"e2e-node","public_address":"127.0.0.1"}')
node=$(jq -r .node.id <<<"$created")
token=$(jq -r .enrollment.token <<<"$created")
panel_address=$(jq -r .enrollment.panel_address <<<"$created")
call 201 POST "/admin/nodes/$node/allocations" \
	"{\"ip\":\"127.0.0.1\",\"ports\":\"$game_port-$((game_port + 9))\"}" >/dev/null
enroll "$work/daemon"
start_node_a
ok 'the node is online'

: >"$work/failures"
results=()
for part in "${parts[@]}"; do
	before=$(wc -l <"$work/failures")
	set +e
	(
		set -e
		"part_$part"
	)
	status=$?
	set -e
	# A part that restarted these has written their new IDs.
	panel_pid=$(<"$work/panel.pid")
	daemon_pid=$(<"$work/daemon.pid")
	if ((status == 0 && $(wc -l <"$work/failures") == before)); then
		results+=("$part: passed")
	else
		results+=("$part: FAILED")
		tail -n 30 "$work/daemon.log" | sed 's/^/  daemon: /'
		tail -n 30 "$work/panel.log" | sed 's/^/  panel: /'
	fi
	remove_servers
done

stop_daemon
step 'results'
printf '%s\n' "${results[@]}"
cat "$work/failures"
[[ " ${results[*]} " != *FAILED* ]] || exit 1
echo "PASSED: ${parts[*]}"
