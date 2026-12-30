#!/usr/bin/env bash
# Milestones 2 and 3 for real: a panel, a daemon, Docker and a game server.
#
#   DATABASE_URL=postgres://… tools/e2e-node.sh [--fast]
#
# Without --fast it installs Minecraft from the bundled template, which downloads Paper and
# accepts the Minecraft EULA for a server that is deleted again. With --fast it puts a template
# for a tiny shell server into its own database, needs no download, and also checks how
# containers are confined, crashes, running out of memory, kill and reinstall. After that,
# tools/e2e-node/egg.sh imports an egg, installs it as root, and changes its settings and
# template while it runs.
#
# tools/e2e-node/files.sh then moves files over HTTP and SFTP (5 GiB without --fast, which needs
# 16 GiB of free disk), tries to get out of the server's directory, and interrupts transfers. tools/e2e-node/backups.sh
# backs the server up to the node's disk and to a real S3 server, and restores it from both.
# tools/e2e-node/cli.sh does the same kinds of thing with the shirogane command and an API key.
# tools/e2e-node/move.sh moves it to a second daemon and back, after two moves that fail.
#
# Run it as root, which the daemon needs. DATABASE_URL names a PostgreSQL server where it may
# create a database. It removes only what it made.
set -euo pipefail
cd "$(dirname "$0")/.."

mode=full
case ${1:-} in
'') ;;
--fast) mode=fast ;;
*)
	echo "usage: $0 [--fast]" >&2
	exit 2
	;;
esac

. tools/e2e-node/common.sh

: "${DATABASE_URL:?set DATABASE_URL to a PostgreSQL server where a database may be created}"
for tool in cargo curl jq psql docker node iptables ip sha256sum python3 sftp ssh-keygen ssh-keyscan; do
	command -v "$tool" >/dev/null || die "$tool is not installed"
done
[[ $(id -u) == 0 ]] || die 'run it as root: akagane run needs it'

http_port=${E2E_NODE_HTTP_PORT:-8147}
grpc_port=${E2E_NODE_GRPC_PORT:-8148}
probe_port=${E2E_NODE_PROBE_PORT:-8149}
game_port=${E2E_NODE_GAME_PORT:-25650}
sftp_port=${E2E_NODE_SFTP_PORT:-8150}
# A link-local address of our own, to prove that game servers cannot reach one.
link_local=${E2E_NODE_LINK_LOCAL:-169.254.214.41}
image=ghcr.io/pterodactyl/yolks:java_25

run=${E2E_NODE_PREFIX:-kurogane-e2e}-$$
set_up

step 'build'
tools/trim-target.sh
cargo build --locked -p kurogane -p akagane -p shirogane
target=$(realpath -m "${CARGO_TARGET_DIR:-target}")
kurogane=$target/debug/kurogane
akagane=$target/debug/akagane
shirogane=$target/debug/shirogane
docker image inspect "$image" >/dev/null 2>&1 || docker pull -q "$image"

step 'a fresh panel'
! curl -s -m 2 "$url/api/v1/health" >/dev/null || die "something already answers on port $http_port"
psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -qc "CREATE DATABASE $database"
database_made=yes
password=$(head -c 18 /dev/urandom | base64)
printf '%s\n' "$password" | DATABASE_URL=$database_url "$kurogane" admin create \
	--username e2e-admin --email e2e-admin@example.test --password-stdin >/dev/null
if [[ $mode == fast ]]; then
	definition=$(jq -c --rawfile script tools/e2e-node/tiny-install.sh '.install.script = $script' \
		tools/e2e-node/tiny-template.json)
	psql "$database_url" -v ON_ERROR_STOP=1 -q -v definition="$definition" <<-'SQL'
		INSERT INTO templates (id, slug, version, source, definition)
		VALUES (gen_random_uuid(), 'e2e-tiny', 1, 'native', :'definition'::jsonb);
	SQL
fi

start_panel

cookie=$(sign_in e2e-admin "$password")
[[ -n $cookie ]] || die 'signing in gave no cookie'

step 'two-factor sign-in, which admins must use'
[[ $(call 403 GET /admin/nodes | jq -r .code) == two_factor_setup_required ]] ||
	die 'an admin without two-factor was not asked to set it up'
set_up_two_factor "$password"
call 200 GET /admin/nodes >/dev/null
[[ $(call 401 POST /auth/login "$(sign_in_body e2e-admin "$password")" | jq -r .code) == two_factor_required ]] ||
	die 'the password alone still signs in'
cookie=$(sign_in e2e-admin "$password" "$recovery_code")
[[ -n $cookie ]] || die 'a recovery code did not sign in'
ok 'set up with a computed code, and a sign-in needs a code from then on'

step 'a node, its ports and its daemon'
created=$(call 201 POST /admin/nodes '{"name":"e2e-node","public_address":"127.0.0.1"}')
node=$(jq -r .node.id <<<"$created")
token=$(jq -r .enrollment.token <<<"$created")
panel_address=$(jq -r .enrollment.panel_address <<<"$created")
call 201 POST "/admin/nodes/$node/allocations" \
	"{\"ip\":\"127.0.0.1\",\"ports\":\"$game_port-$((game_port + 1))\"}" >/dev/null

enroll "$work/daemon"
ok 'the daemon enrolled'
open_files=$(find "$work/daemon" -type f -perm /077)
[[ -z $open_files ]] || die "others may read: $open_files"
[[ -n $(find "$work/daemon" -type f) ]] || die 'enrolment stored nothing'
ok 'what enrolment stored is private'

fingerprint() {
	psql "$database_url" -Atqc "SELECT encode(certificate_fingerprint, 'hex') FROM nodes WHERE id = '$node'"
}
first_fingerprint=$(fingerprint)
[[ -n $first_fingerprint ]] || die 'the panel stored no certificate'
if enroll "$work/second"; then
	die 'the token was accepted twice'
fi
[[ $(fingerprint) == "$first_fingerprint" ]] || die 'the second enrolment changed the certificate'
ok 'the token cannot be used twice'

start_daemon
ok 'the node is online'

step 'a server'
templates=$(get '/admin/templates?limit=100')
if [[ $mode == fast ]]; then
	slug=e2e-tiny
	variables='{}'
	memory=$((512 * 1024 * 1024))
	install_time=120
	start_time=60
	# Small, so that filling it is cheap.
	disk=$((1024 * 1024 * 1024))
else
	slug=minecraft-paper
	variables='{"EULA":"true"}'
	memory=$((2 * 1024 * 1024 * 1024))
	install_time=900
	start_time=600
	disk=$((16 * 1024 * 1024 * 1024))
fi
template=$(jq -r --arg slug "$slug" '.items[] | select(.slug == $slug).id' <<<"$templates")
[[ -n $template ]] || die "no template $slug"
body=$(jq -nc --arg template "$template" --arg node "$node" --argjson memory "$memory" \
	--argjson variables "$variables" --argjson port "$game_port" \
	--argjson disk "$disk" \
	'{name: "e2e", template_id: $template, node_id: $node, port: $port, $variables,
	  limits: {memory_bytes: $memory, cpu_percent: 100, disk_bytes: $disk}}')
reply=$(call 202 POST /servers "$body")
server=$(jq -r .server.id <<<"$reply")
job_succeeds "$(jq -r .job.id <<<"$reply")" "$install_time"
ok 'installed'
wait_server running "$start_time"
ok 'running'

step 'how the container is confined'
inspect=$(docker inspect "$(game_container)" | jq '.[0]')
check() { # what, jq expression that must be true
	jq -e --arg user "$container_user" --arg network "$network" --arg port "$game_port" \
		--argjson memory "$memory" "$2" <<<"$inspect" >/dev/null ||
		die "$1: $(jq -c '{Config: .Config.User, HostConfig: (.HostConfig | {Privileged, CapAdd, CapDrop, SecurityOpt, ReadonlyRootfs, PidsLimit, Memory, NanoCpus, CpuQuota, CpuPeriod, NetworkMode, PidMode, IpcMode, PortBindings}), Mounts}' <<<"$inspect")"
	ok "$1"
}
check 'runs as the configured user' '.Config.User == $user'
check 'not privileged' '.HostConfig.Privileged == false'
check 'no capabilities' '(.HostConfig.CapDrop | index("ALL")) != null and (.HostConfig.CapAdd // []) == []'
check 'no new privileges' '.HostConfig.SecurityOpt | any(startswith("no-new-privileges"))'
check 'default seccomp' '(.HostConfig.SecurityOpt // []) | all(test("unconfined") | not)'
check 'read-only root' '.HostConfig.ReadonlyRootfs == true'
check 'memory limit' '.HostConfig.Memory == $memory'
check 'CPU limit of one core' \
	'.HostConfig.NanoCpus == 1e9 or (.HostConfig.CpuQuota > 0 and .HostConfig.CpuQuota == .HostConfig.CpuPeriod)'
check 'process limit' '.HostConfig.PidsLimit > 0'
check 'a bounded log' \
	'.HostConfig.LogConfig.Config as $log | ($log."max-size" // "") != "" and ($log."max-file" // "") != ""'
check 'on the game network' '.HostConfig.NetworkMode == $network'
check 'no host namespaces' '.HostConfig.PidMode != "host" and .HostConfig.IpcMode != "host"'
check 'one writable directory' '[.Mounts[] | select(.RW and .Type != "tmpfs")] | length == 1'
check 'no Docker socket' '[.Mounts[] | select(.Source | test("docker\\.sock"))] == []'
check 'the port, TCP and UDP, on its address only' \
	'[.HostConfig.PortBindings | to_entries[] | "\(.key) \(.value[].HostIp):\(.value[].HostPort)"] | sort
	 == ["\($port)/tcp 127.0.0.1:\($port)", "\($port)/udp 127.0.0.1:\($port)"]'
server_files=$(jq -r '.Mounts[] | select(.RW and .Type != "tmpfs").Source' <<<"$inspect")

[[ $(docker network inspect -f '{{index .Options "com.docker.network.bridge.enable_icc"}}' "$network") == false ]] ||
	die 'containers on the game network may talk to each other'
ok 'no traffic between containers'
for chain in DOCKER-USER INPUT; do
	iptables -L "$chain" -n -v | grep -F "/* akagane:$network */" | grep -F "$bridge" |
		grep -q 'DROP.*169\.254\.0\.0/16' || die "no link-local rule in $chain for $bridge"
	ok "$chain drops link-local traffic from $bridge"
done

if ! ip address show dev lo | grep -qF " $link_local/32 "; then
	ip address add "$link_local/32" dev lo
	address_added=yes
fi
node -e 'require("node:net").createServer((s) => s.end()).listen(Number(process.argv[1]), "0.0.0.0")' \
	"$probe_port" &
listener_pid=$!
probe="exec 3<>/dev/tcp/$link_local/$probe_port"
wait_for 'the probe listener' 10 timeout 2 bash -c "$probe"
# The control: without the rules a container does reach the address.
timeout 60 docker run --rm --name "$run-probe" --log-driver none --memory 256m \
	--entrypoint timeout "$image" 5 bash -c "$probe" ||
	die 'the probe does not work from an ordinary container, so it would prove nothing'
game=$(game_container)
! docker exec "$game" timeout 5 bash -c "$probe" 2>/dev/null ||
	die 'the game server reaches a link-local address'
ok 'the game server cannot reach a link-local address'

step 'the console'
send list 'players online'
ok 'a command was answered'
if [[ $mode == fast ]]; then
	console "$work/start.jsonl" '' --for 3
	for who in install server; do
		for fact in "uid ${container_user%:*}" 'CapEff: 0000000000000000' 'NoNewPrivs: 1' \
			'Seccomp: 2' 'rootfs read-only' 'tmp writable'; do
			jq -se --arg line "$who $fact" 'any(.[]; .text == $line)' "$work/start.jsonl" >/dev/null ||
				die "the $who container did not report '$fact'"
		done
		ok "the $who container is confined"
	done
fi

ticks() { jq -r 'select(.source == "server") | .text | select(startswith("tick "))[5:]' "$@"; }

resumes() { # what was restarted, last line seen before
	local marker="after-$1-restart" last=$2
	sleep 3
	console "$work/$1.jsonl" "?after=$last" --send "say $marker" --until "$marker" --timeout 90 ||
		die "the console does not work after the $1 restart"
	jq -se --argjson last "$last" \
		'[.[] | select(.seq) | .seq] as $seqs
		 | $seqs == ($seqs | unique) and ($seqs | all(. > $last))' "$work/$1.jsonl" >/dev/null ||
		die "lines repeat or go back after the $1 restart"
}
snapshot() {
	console "$work/before.jsonl" '' --for 3
	jq -s '[.[] | select(.seq) | .seq] | max' "$work/before.jsonl"
}

step 'restart the panel'
before=$(identity)
last=$(snapshot)
stop_process "$panel_pid"
panel_pid=
sleep 5
start_panel
wait_for 'the node to reconnect' 90 node_state_is online
wait_server running 60
[[ $(identity) == "$before" ]] || die "the container changed: $before, now $(identity)"
ok 'the same container, started at the same time'
# The panel reads the secret with `secret.key` from its data directory, which it has to keep.
wait_for 'a code that was not used' 40 a_new_code_is_due
[[ -n $(sign_in e2e-admin "$password" "$(totp "$totp_secret")") ]] ||
	die 'no sign-in with a code after the restart'
ok 'a code still signs in'
resumes panel "$last"
jq -se --argjson last "$last" \
	'(any(.[]; .skipped) | not)
	 and ([.[] | select(.seq) | .seq] as $seqs | $seqs == [range($last + 1; $last + 1 + ($seqs | length))])' \
	"$work/panel.jsonl" >/dev/null || die 'lines were lost across the panel restart'
if [[ $mode == fast ]]; then
	ticks "$work/before.jsonl" "$work/panel.jsonl" | awk 'NR > 1 && $1 != last + 1 { exit 1 } { last = $1 }' ||
		die 'the server printed lines that the console lost or repeated'
fi
ok 'the console resumes with no line lost or repeated'

step 'restart the daemon'
before=$(identity)
last=$(snapshot)
stop_daemon
sleep 5
[[ $(identity) == "$before" ]] || die 'stopping the daemon touched the container'
start_daemon
wait_server running 60
[[ $(identity) == "$before" ]] || die "the container changed: $before, now $(identity)"
ok 'the same container, started at the same time'
resumes daemon "$last"
if [[ $mode == fast ]]; then
	repeated=$(ticks "$work/before.jsonl" "$work/daemon.jsonl" | sort -n | uniq -d)
	[[ -z $repeated ]] || die "lines were sent again after the daemon restart: ticks $repeated"
	missed=$(ticks "$work/before.jsonl" "$work/daemon.jsonl" | awk 'NR > 1 { gap += $1 - last - 1 } { last = $1 } END { print gap + 0 }')
	echo "note: $missed lines printed while the daemon was away did not reach the console"
fi
ok 'the console resumes'

step 'stop and start'
power stop
wait_server offline 90
[[ $(get "/servers/$server" | jq -c '[.status.exit_code, .status.out_of_memory]') == '[0,false]' ]] ||
	die "it did not stop cleanly: $(get "/servers/$server" | jq -c .status)"
[[ -z $(containers --filter status=running) ]] || die 'a container still runs'
ok 'stopped cleanly'
power start
wait_server running "$start_time"
[[ $(identity) != "$before" ]] || die 'the start time did not change'
send list 'players online'
ok 'started again'

if [[ $mode == fast ]]; then
	# Seconds since boot. $SECONDS follows the wall clock, which may be set back during a wait.
	uptime_seconds() { cut -d. -f1 /proc/uptime; }
	# Fails unless the server stays crashed for about that long and then runs again.
	restarts_after() { # seconds
		local from waited
		wait_server crashed 30
		from=$(uptime_seconds)
		wait_for 'the automatic restart' $(($1 + 30)) server_is running
		waited=$(($(uptime_seconds) - from))
		((waited >= $1 - 1)) || die "restarted after $waited s, not $1 s"
	}

	step 'a crash'
	send crash 'Crashing'
	restarts_after 5
	ok 'restarted 5 s after a crash'

	step 'out of memory'
	send oom 'Eating memory'
	wait_server crashed 90
	[[ $(get "/servers/$server" | jq .status.out_of_memory) == true ]] || die 'not reported as out of memory'
	ok 'reported as out of memory'
	restarts_after 15
	ok 'restarted 15 s after the second crash'

	step 'stop during the restart delay'
	send crash 'Crashing'
	wait_server crashed 30
	power stop
	sleep 65
	server_is crashed || die 'the cancelled restart happened, or the server left crashed'
	[[ -z $(containers --filter status=running) ]] || die 'a container runs after the restart was cancelled'
	ok 'the pending restart was cancelled'

	step 'a server that ignores stop'
	power start
	wait_server running
	send hang 'Ignoring stop'
	from=$(uptime_seconds)
	power stop
	wait_server offline 40
	(($(uptime_seconds) - from >= 9)) || die "killed after $(($(uptime_seconds) - from)) s, before the 10 s were up"
	[[ $(get "/servers/$server" | jq .status.exit_code) == 137 ]] || die 'it was not killed'
	ok 'killed after the stop timeout'

	step 'kill'
	power start
	wait_server running
	send hang 'Ignoring stop'
	from=$(uptime_seconds)
	power kill
	wait_server offline 30
	(($(uptime_seconds) - from < 9)) || die 'kill waited like a stop'
	ok 'killed at once'

	step 'reinstall'
	job_succeeds "$(call 202 POST "/servers/$server/reinstall" '{"name":"e2e"}' | jq -r .job.id)" "$install_time"
	wait_server offline
	power start
	wait_server running
	ok 'reinstalled and started'
fi

. tools/e2e-node/files.sh

. tools/e2e-node/backups.sh

# Before the move: a panel that restarts after one numbers the console's lines from lower again.
. tools/e2e-node/cli.sh

. tools/e2e-node/move.sh

if [[ $mode == fast ]]; then
	step 'a directory the running server keeps refilling'
	send refill 'Refilling'
	refilled() { (($(find "$server_files/refill" -type f 2>/dev/null | wc -l) > 20000)); }
	wait_for 'the directory to fill' 60 refilled
	from=$(centiseconds)
	expect 'deleting a directory that is being refilled' 409 \
		"$(change delete '{"paths":["/refill"],"permanent":true}')"
	took=$((($(centiseconds) - from) / 100))
	((took < 10)) || die "answered after $took s"
	[[ $(jq -r .code "$work/reply") == conflict ]] || die "another problem: $(cat "$work/reply")"
	send list 'players online'
	ok "409 after $took s, and the server goes on"
	# The server is deleted below with a file delete on that directory under way.
	wait_for 'the directory to fill again' 60 refilled
	curl -sS -m 120 -o /dev/null -w '%{http_code}' -X POST -H "origin: $origin" -H "cookie: $cookie" \
		-H 'content-type: application/json' --data-binary '{"paths":["/refill"],"permanent":true}' \
		"$files_url/delete" >"$work/refill.status" &
	refill_pid=$!
	sleep 0.5
	kill -0 "$refill_pid" || die 'the file delete ended before the server was deleted, so this proves nothing'
fi

step 'delete'
job=$(call 202 DELETE "/servers/$server" '{"name":"e2e"}' | jq -r .job.id)
job_succeeds "$job" 120
call 404 GET "/servers/$server" >/dev/null
[[ -z $(containers) ]] || die "containers are left: $(containers)"
ok 'the container is gone'
if [[ $mode == fast ]]; then
	wait "$refill_pid" || die 'the file delete was never answered'
	ok "the server was deleted while it refilled a directory under a file delete (answered $(cat "$work/refill.status"))"
fi
[[ ! -e $server_files ]] || die "files are left in $server_files"
leftovers=$(find "$work/daemon" -path "*$server*" -not -path "$work/daemon/backups/*")
[[ -z $leftovers ]] || die "files are left: $leftovers"
ok 'the files are gone'
no_backups() { [[ -z $(find "$work/daemon/backups" -path "*$server*") ]]; }
wait_for 'its backups to be removed' 60 no_backups
ok 'its backups are gone'
[[ $(cat "$canary_dir/secret") == "$canary" ]] || die 'deleting the server followed a link out of it'
ok 'nothing outside the server went with it'
[[ $(get "/admin/nodes/$node/allocations?limit=100" | jq '[.items[] | select(.server_id)] | length') == 0 ]] ||
	die 'the ports are still taken'
ok 'the ports are free'

[[ $mode != fast ]] || . tools/e2e-node/egg.sh

stop_daemon
echo "PASSED ($mode)"
