# shellcheck shell=bash
# What tools/e2e-node.sh and tools/e2e-eggs.sh share: a panel with its own database, one node
# with its daemon, and calls to the API. Sourcing it only defines functions. The script runs in
# the project's root, sets `run` and the ports, calls `set_up`, and creates the database
# `$database` itself.

die() {
	echo "FAILED: $*" >&2
	exit 1
}
ok() { echo "ok: $*"; }
step() { echo "== $*"; }

# Makes the working directory and arranges for everything to be removed at the end.
set_up() {
	database=${run//-/_}
	origin=http://localhost:$http_port
	url=http://127.0.0.1:$http_port
	work=$(mktemp -d)
	database_url=$(node -e 'const u = new URL(process.argv[1]); u.pathname = `/${process.argv[2]}`; console.log(u.href)' \
		"$DATABASE_URL" "$database")

	# Everything this script assumes about the daemon's settings is here.
	network=$run
	namespace=$run
	container_user=61814:61814
	bridge=ak-$(printf %s "$network" | sha256sum | cut -c1-8)
	# `env` becomes the program it starts, so `$!` is the daemon itself.
	daemon_env=(env AKAGANE_DOCKER_NETWORK="$network" AKAGANE_NAMESPACE="$namespace"
		AKAGANE_CONTAINER_USER="$container_user" AKAGANE_SFTP_LISTEN="127.0.0.1:$sftp_port")
	server_label=$namespace.server

	panel_pid=
	daemon_pid=
	second_pid=
	listener_pid=
	address_added=
	database_made=
	cookie=
	server=
	sftp_pid=
	console_pid=
	swapper_pid=
	log_pid=
	canary_dir=

	trap cleanup EXIT
	# A write to a session that has ended is an error, not a reason to die.
	trap '' PIPE
	trap 'exit 130' INT TERM
}

containers() { docker ps -aq --no-trunc --filter "label=$server_label" "$@"; }

stop_process() {
	local pid=$1
	[[ -n $pid ]] || return 0
	kill "$pid" 2>/dev/null || return 0
	for _ in $(seq 100); do
		kill -0 "$pid" 2>/dev/null || break
		sleep 0.1
	done
	kill -9 "$pid" 2>/dev/null || true
	wait "$pid" 2>/dev/null || true
}

remove_firewall_rules() {
	local chain number
	for chain in DOCKER-USER INPUT; do
		# From the bottom up, so that the numbers above stay what they were.
		for number in $(iptables -L "$chain" -n --line-numbers 2>/dev/null |
			grep -F "/* akagane:$network */" | awk '{print $1}' | sort -rn); do
			iptables -D "$chain" "$number"
		done
	done
}

cleanup() {
	local status=$?
	set +e
	if [[ $status -ne 0 ]]; then
		echo '--- panel log ---' >&2
		tail -n 80 "$work/panel.log" >&2
		echo '--- daemon log ---' >&2
		tail -n 80 "$work/daemon.log" >&2
		[[ ! -f $work/second.log ]] || tail -n 40 "$work/second.log" >&2
		for id in $(containers); do
			echo "--- container ${id:0:12} ---" >&2
			docker inspect -f '{{.Name}} {{.State.Status}} exit={{.State.ExitCode}} oom={{.State.OOMKilled}}' "$id" >&2
			docker logs --tail 40 "$id" >&2
		done
	fi
	stop_process "$sftp_pid"
	stop_process "$console_pid"
	stop_process "$swapper_pid"
	stop_process "$log_pid"
	stop_process "$daemon_pid"
	stop_process "$second_pid"
	stop_process "$panel_pid"
	stop_process "$listener_pid"
	# The second is what move.sh gives its own daemon.
	for id in $(containers) $(server_label=$run-b.server containers); do
		volumes=$(docker inspect -f '{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}} {{end}}{{end}}' "$id")
		docker rm -f "$id" >/dev/null
		# Unquoted: a list of names.
		[[ -z ${volumes// /} ]] || docker volume rm $volumes >/dev/null
	done
	docker rm -f "$run-probe" "$run-s3" >/dev/null 2>&1
	for network in "$run" "$run-b"; do
		docker network rm "$network" >/dev/null 2>&1
		remove_firewall_rules
	done
	[[ -z $address_added ]] || ip address del "$link_local/32" dev lo
	[[ -z $database_made ]] ||
		psql "$DATABASE_URL" -qc "DROP DATABASE IF EXISTS $database WITH (FORCE)"
	[[ -z $canary_dir ]] || rm -rf "$canary_dir"
	rm -rf "$work"
	exit "$status"
}
# Waits until a command succeeds. A process that has died ends the wait at once.
wait_for() { # what, seconds, command
	local what=$1 deadline=$((SECONDS + $2))
	shift 2
	until "$@" >/dev/null 2>&1; do
		[[ -z $panel_pid ]] || kill -0 "$panel_pid" 2>/dev/null || die "the panel exited while waiting for $what"
		[[ -z $daemon_pid ]] || kill -0 "$daemon_pid" 2>/dev/null || die "the daemon exited while waiting for $what"
		((SECONDS < deadline)) || die "waited too long for $what"
		sleep 0.5
	done
}

call() { # expected status, method, path, body
	local status
	status=$(curl -sS -m 60 -o "$work/reply" -w '%{http_code}' -X "$2" \
		-H "origin: $origin" -H "cookie: $cookie" \
		${4:+-H 'content-type: application/json' --data-binary "$4"} \
		"$url/api/v1$3")
	if [[ $status != "$1" ]]; then
		echo "$2 $3: expected $1, got $status: $(cat "$work/reply")" >&2
		return 1
	fi
	cat "$work/reply"
}
get() { call 200 GET "$1"; }

node_state_is() { [[ $(get "/admin/nodes/$node" | jq -r .state) == "$1" ]]; }
server_is() { [[ $(get "/servers/$server" | jq -r .status.state) == "$1" ]]; }
job_is() { [[ $(get "/jobs/$1" | jq -r .status) == "$2" ]]; }
wait_server() { wait_for "the server to be $1" "${2:-60}" server_is "$1"; }
job_is_over() { job_is "$1" succeeded || job_is "$1" failed; }
wait_job() { # job, seconds
	wait_for "job $1 to end" "$2" job_is_over "$1"
}
job_succeeds() { # job, seconds
	local job=$1 deadline=$((SECONDS + $2)) status
	while :; do
		status=$(get "/jobs/$job" | jq -r .status)
		[[ $status != succeeded ]] || return 0
		[[ $status != failed ]] || die "the job failed: $(get "/jobs/$job" | jq -r .error)"
		((SECONDS < deadline)) || die "the job is still $status after $2 s"
		sleep 1
	done
}
power() { call 202 POST "/servers/$server/power" "{\"action\":\"$1\"}" >/dev/null; }

console() { # output file, query, arguments of console.mjs
	local output=$1 query=$2
	shift 2
	E2E_COOKIE=$cookie E2E_ORIGIN=$origin node tools/e2e-node/console.mjs \
		"ws://127.0.0.1:$http_port/api/v1/servers/$server/ws$query" "$@" >"$output"
}
send() { # command, pattern of the answer
	console "$work/send.jsonl" '' --send "$1" --until "$2" --timeout 60 ||
		die "no answer to '$1' matching '$2'"
}

game_container() {
	local found
	found=$(containers --filter status=running)
	[[ $(wc -w <<<"$found") == 1 ]] || die "expected one running container, found: ${found:-none}"
	echo "$found"
}
identity() { docker inspect -f '{{.Id}} {{.State.StartedAt}}' "$(game_container)"; }

start_panel() {
	env DATABASE_URL="$database_url" KUROGANE_LISTEN="127.0.0.1:$http_port" \
		KUROGANE_PUBLIC_URL="$origin" KUROGANE_NODE_LISTEN="127.0.0.1:$grpc_port" \
		KUROGANE_NODE_ADDRESS="127.0.0.1:$grpc_port" KUROGANE_DATA_DIR="$work/panel" \
		"$kurogane" serve >>"$work/panel.log" 2>&1 &
	panel_pid=$!
	wait_for 'the panel to answer' 60 curl -fsS -m 2 "$url/api/v1/health"
}
sign_in_body() { # login, password, two-factor code if any
	jq -nc --arg login "$1" --arg password "$2" --arg code "${3:-}" \
		'{$login, $password} + if $code == "" then {} else {$code} end'
}
sign_in() { # login, password, code if any; prints the session cookie
	curl -fsS -D - -o /dev/null -H "origin: $origin" -H 'content-type: application/json' \
		--data-binary "$(sign_in_body "$@")" \
		"$url/api/v1/auth/login" | sed -n 's/^set-cookie: \([^;]*\).*/\1/ip' | tr -d '\r'
}

# The six digits an authenticator app shows now for a base32 secret (RFC 6238).
totp() { # secret
	python3 - "$1" <<-'PY'
		import base64, hmac, struct, sys, time
		secret = sys.argv[1]
		key = base64.b32decode(secret + "=" * (-len(secret) % 8))
		mac = hmac.digest(key, struct.pack(">Q", int(time.time()) // 30), "sha1")
		word = struct.unpack(">I", mac[mac[-1] & 15 :][:4])[0] & 0x7FFFFFFF
		print(f"{word % 1_000_000:06}")
	PY
}

# Admins must use two-factor unless a rule says otherwise, so the signed-in admin sets it up as a
# person would. Sets `totp_secret` and `recovery_code`.
set_up_two_factor() { # password
	totp_secret=$(call 200 POST /account/two-factor/setup \
		"$(jq -nc --arg password "$1" '{$password}')" | jq -r .secret)
	recovery_code=$(call 200 POST /account/two-factor/enable \
		"{\"code\":\"$(totp "$totp_secret")\"}" | jq -r '.codes[0]')
	# The 30 second step of that code, which cannot be used again.
	totp_step=$(($(date +%s) / 30))
}
a_new_code_is_due() { (($(date +%s) / 30 > totp_step)); }

enroll() { # data directory
	printf '%s\n' "$token" | "${daemon_env[@]}" AKAGANE_DATA_DIR="$1" \
		"$akagane" enroll --panel "$panel_address" --token-stdin
}
start_daemon() {
	# No AKAGANE_PANEL: the address given at enrolment has to have been kept.
	"${daemon_env[@]}" AKAGANE_DATA_DIR="$work/daemon" "$akagane" run >>"$work/daemon.log" 2>&1 &
	daemon_pid=$!
	wait_for 'the node to be online' 90 node_state_is online
}
stop_daemon() {
	stop_process "$daemon_pid"
	daemon_pid=
}
