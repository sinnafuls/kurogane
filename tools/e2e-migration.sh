#!/usr/bin/env bash
# Milestone 7 for real: three servers move from a Pterodactyl panel 1.15.3 with Wings 1.13.6 to
# Kurogane, as docs/api/migration.md describes it.
#
#   tools/e2e-migration.sh
#
# It starts the other panel, its Wings, MariaDB, Redis and a PostgreSQL for Kurogane in containers
# on private networks of its own, with no published port, fills four servers there, and copies
# them with a real Kurogane panel and daemon. Then it checks every file, owner, member, schedule,
# port and limit, that the source was only read, and that the key and password are kept nowhere.
#
# Run it by hand, as root, on a Linux with Docker. It needs about 4 GiB of free disk. It removes
# what it made, also when it fails, and the images it had to pull. It says PASSED only when every
# check passed. KG_PTERO_NET and KG_PTERO_WINGS_NET are the first three octets of its two /24
# networks, for when the usual ones are taken.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/e2e-node/common.sh
here=tools/e2e-migration

for tool in cargo curl jq docker node python3 openssl ssh-keygen ssh-keyscan nsenter iptables ip sha256sum; do
	command -v "$tool" >/dev/null || die "$tool is not installed"
done
[[ $(id -u) == 0 ]] || die 'run it as root: akagane run needs it'

http_port=${E2E_MIGRATION_HTTP_PORT:-8347}
grpc_port=${E2E_MIGRATION_GRPC_PORT:-8348}
sftp_port=${E2E_MIGRATION_SFTP_PORT:-8350}
net=${KG_PTERO_NET:-10.213.77}
wings_net=${KG_PTERO_WINGS_NET:-10.214.77}
db_ip=$net.10 redis_ip=$net.11 panel_ip=$net.12 wings_ip=$net.13 pg_ip=$net.14

mariadb_image=mariadb:11.8
redis_image=redis:7-alpine
postgres_image=postgres:18-alpine
pterodactyl_image=ghcr.io/pterodactyl/panel:v1.15.3
wings_image=ghcr.io/pterodactyl/wings:v1.13.6
game_image=ghcr.io/pterodactyl/yolks:debian

run=kg-ptero-$$
v6_prefix=fd6b:6770:$(printf %x $(($$ % 65536)))
DATABASE_URL=unused://
pg_password=$(openssl rand -hex 16)
DATABASE_URL="postgres://postgres:$pg_password@$pg_ip:5432/postgres"
set_up

# The containers that have to keep running. Every wait, also those of common.sh, gives up as soon
# as one of them has exited.
up=()
still_running() {
	local name
	for name in "${up[@]}"; do
		[[ $(docker inspect -f '{{.State.Running}}' "$name") != true ]] || continue
		echo "--- $name ---" >&2
		docker logs --tail 30 "$name" >&2
		die "$name exited"
	done
}
# Not the time of day: the clock of a virtual machine may be set while we wait.
uptime_seconds() { cut -d . -f 1 /proc/uptime; }
wait_for() { # what, seconds, command
	local what=$1 deadline=$(($(uptime_seconds) + $2))
	shift 2
	until "$@" >/dev/null 2>&1; do
		still_running
		[[ -z $panel_pid ]] || kill -0 "$panel_pid" 2>/dev/null || die "the panel exited while waiting for $what"
		[[ -z $daemon_pid ]] || kill -0 "$daemon_pid" 2>/dev/null || die "the daemon exited while waiting for $what"
		(($(uptime_seconds) < deadline)) || die "waited too long for $what"
		sleep 0.5
	done
}

pulled=()
source_made=
failures=()
bad() {
	echo "FAIL: $*" >&2
	failures+=("$*")
}

remove_source() {
	[[ -n $source_made ]] || return 0
	up=()
	if [[ $1 -ne 0 ]]; then
		for name in db panel wings; do
			echo "--- source $name ---" >&2
			docker logs --tail 30 "$run-$name" >&2
		done
	fi
	# Wings makes containers of its own, on its network.
	for id in $(docker ps -aq --filter "network=$run-wings"); do
		docker rm -f -v "$id" >/dev/null
	done
	for name in wings panel db redis pg; do
		docker rm -f -v "$run-$name" >/dev/null 2>&1
	done
	docker network rm "$run-net" "$run-wings" >/dev/null 2>&1
	# Only those that were not there before. One that someone else uses by now stays.
	for image in "${pulled[@]}"; do
		docker rmi "$image" >/dev/null 2>&1
	done
}
trap 'status=$?; set +e; remove_source "$status"; (exit "$status"); cleanup' EXIT

step 'build'
tools/trim-target.sh
cargo build --locked -p kurogane -p akagane
target=$(realpath -m "${CARGO_TARGET_DIR:-target}")
kurogane=$target/debug/kurogane
akagane=$target/debug/akagane

step 'the images'
for image in "$mariadb_image" "$redis_image" "$postgres_image" "$pterodactyl_image" "$wings_image" "$game_image"; do
	if ! docker image inspect "$image" >/dev/null 2>&1; then
		docker pull -q "$image"
		pulled+=("$image")
	fi
done

step 'a Pterodactyl panel'
! curl -s -m 2 "$url/api/v1/health" >/dev/null || die "something already answers on port $http_port"
source_made=yes
docker network create --subnet "$net.0/24" "$run-net" >/dev/null
docker network create --subnet "$wings_net.0/24" --gateway "$wings_net.1" \
	--ipv6 --subnet "$v6_prefix::/64" "$run-wings" >/dev/null
source_password=$(openssl rand -base64 18)
db_password=$(openssl rand -hex 16)
docker run -d --name "$run-pg" --network "$run-net" --ip "$pg_ip" \
	-e POSTGRES_PASSWORD="$pg_password" "$postgres_image" >/dev/null
# Without TLS, on a network of its own: the certificate MariaDB makes for itself is not valid yet
# when the clock is set back while it starts. The panel's image has a client of its own, which
# asks for TLS unless told not to.
printf '[mariadbd]\nskip-ssl\n[client]\nskip-ssl\n' >"$work/no-tls.cnf"
chmod 644 "$work/no-tls.cnf"
docker run -d --name "$run-db" --network "$run-net" --ip "$db_ip" \
	-v "$work/no-tls.cnf:/etc/mysql/conf.d/no-tls.cnf:ro" \
	-e MARIADB_ROOT_PASSWORD="$db_password" -e MARIADB_DATABASE=panel "$mariadb_image" >/dev/null
docker run -d --name "$run-redis" --network "$run-net" --ip "$redis_ip" "$redis_image" >/dev/null
source_url=http://$panel_ip
docker run -d --name "$run-panel" --network "$run-net" --ip "$panel_ip" \
	-e APP_URL="$source_url" -e APP_ENV=production -e APP_ENVIRONMENT_ONLY=false \
	-e APP_TIMEZONE=UTC -e APP_SERVICE_AUTHOR=e2e@example.test \
	-e DB_HOST="$db_ip" -e DB_USERNAME=root -e DB_PASSWORD="$db_password" -e DB_DATABASE=panel \
	-e REDIS_HOST="$redis_ip" -e CACHE_DRIVER=redis -e SESSION_DRIVER=redis -e QUEUE_DRIVER=redis \
	-e MAIL_DRIVER=log -e PTERODACTYL_TELEMETRY_ENABLED=false \
	-v /app/var -v "$work/no-tls.cnf:/etc/my.cnf.d/zz-no-tls.cnf:ro" "$pterodactyl_image" >/dev/null
up=("$run-pg" "$run-db" "$run-redis" "$run-panel")

panel_is_up() {
	curl -fsS -m 5 -o /dev/null "$source_url/auth/login"
}
wait_for 'the other panel' 400 panel_is_up
ok 'migrated, seeded and answering'
# Its web server notes no requests by itself. These show what Kurogane asks for.
docker exec "$run-panel" sh -c \
	'sed -i "s#access_log off;\$#access_log /var/log/nginx/e2e.log;#" /etc/nginx/http.d/panel.conf && nginx -s reload'
docker cp "$here/seed.php" "$run-panel:/tmp/seed.php"
docker cp "$here/egg.json" "$run-panel:/tmp/egg.json"
seed() { # what, input
	printf '%s' "$2" >"$work/seed.json"
	docker cp "$work/seed.json" "$run-panel:/tmp/seed.json"
	docker exec "$run-panel" php /tmp/seed.php "$1" /tmp/seed.json
}

step 'its users, node, ports and Wings'
source_dir=$work/source
volumes=$source_dir/volumes
mkdir -p "$volumes" "$source_dir/etc"
seeded=$(seed nodes "$(jq -nc --arg password "$source_password" --arg wings_ip "$wings_ip" --arg volumes "$volumes" '
	def user($name; $email): {username: $name, email: $email, password: $password};
	{$wings_ip, $volumes,
	 users: {admin: user("srcadmin"; "source-admin@example.test"),
	         a: user("owner.alpha"; "Owner.Alpha@Example.Test"),
	         b: user("ownerbravo"; "E2E-Admin@Example.Test"),
	         c: user("ownercharlie"; "owner-charlie@other.test"),
	         m: user("member"; "member@third.test")},
	 ports: {"26500": "", "26501": "", "26502": "game", "26503": "", "26510": "query port", "26511": "rcon"}}')")
api_key=$(jq -r .key <<<"$seeded")
key_identifier=$(jq -r .key_identifier <<<"$seeded")
[[ $api_key == ptlc_* ]] || die 'no account key'

jq --arg base "$source_dir" --arg remote "$source_url" --arg network "$run-wings" \
	--arg subnet "$wings_net.0/24" --arg gateway "$wings_net.1" --arg v6 "$v6_prefix::" '
	.wings + {debug: true, remote: $remote,
		system: {root_directory: $base, data: ($base + "/volumes"), log_directory: ($base + "/log"),
			archive_directory: ($base + "/archives"), backup_directory: ($base + "/backups"),
			tmp_directory: ($base + "/tmp"), enable_log_rotate: false, sftp: {bind_port: 2022},
			passwd: {directory: ($base + "/passwd")}, machine_id: {directory: ($base + "/machine-id")}},
		docker: {network: {name: $network, network_mode: $network, interface: $gateway,
			interfaces: {v4: {subnet: $subnet, gateway: $gateway},
				v6: {subnet: ($v6 + "/64"), gateway: ($v6 + "1")}}}}}' <<<"$seeded" >"$source_dir/etc/config.yml"
docker run -d --name "$run-wings" --network "$run-net" --ip "$wings_ip" \
	-e TZ=UTC -e WINGS_UID=988 -e WINGS_GID=988 -e WINGS_USERNAME=pterodactyl \
	-v /var/run/docker.sock:/var/run/docker.sock -v /var/lib/docker/containers/:/var/lib/docker/containers/ \
	-v "$source_dir:$source_dir" -v "$source_dir/etc:/etc/pterodactyl" "$wings_image" >/dev/null
up+=("$run-wings")
wings_is_up() {
	docker logs "$run-wings" 2>&1 | grep -q 'sftp server listening'
}
wait_for 'Wings' 120 wings_is_up
ok "Wings $(docker exec "$run-wings" /usr/bin/wings version | head -n 1)"

step 'four servers there'
few='["websocket.connect","control.console","control.start","control.stop","file.read","file.read-content",
	"file.create","file.update","startup.read","backup.read","backup.create","allocation.read","allocation.update",
	"database.read","database.view_password","schedule.read","schedule.create","settings.rename",
	"activity.read","user.read"]'
bungee_command='java -Xms64M -XX:MaxRAMPercentage=90.0 -jar {{SERVER_JARFILE}} --e2e'
servers=$(seed servers "$(jq -nc --argjson few "$few" --arg command "$bungee_command" --arg game "$game_image" '
	def java: "ghcr.io/pterodactyl/yolks:java_21";
	{egg_file: "/tmp/egg.json", servers: {
	alpha: {name: "kg-ptero alpha", egg: "own", owner: "owner.alpha@example.test", image: $game,
		environment: {GREETING: "hello from the source", TICKS: "42", HIDDEN_TOKEN: "only-admins"},
		memory: 1024, cpu: 100, disk: 4096, ports: [26500],
		limits: {databases: 2, allocations: 3, backups: 5}, subusers: {"member@third.test": $few}},
	bravo: {name: "kg-ptero bravo ünï 🎮", egg: "Bungeecord", owner: "e2e-admin@example.test", image: java,
		startup: $command, environment: {BUNGEE_VERSION: "1234", SERVER_JARFILE: "proxy.jar"},
		memory: 768, cpu: 250, disk: 2048, ports: [26501],
		limits: {databases: 0, allocations: 0, backups: 0},
		schedules: [{name: "nightly", cron_minute: "15", cron_hour: "4", cron_day_of_month: "1",
			cron_month: "7", cron_day_of_week: "*", only_when_online: true,
			tasks: [{action: "command", payload: "say backing up", time_offset: 0, continue_on_failure: false},
				{action: "power", payload: "restart", time_offset: 30, continue_on_failure: true},
				{action: "backup", payload: "*.log", time_offset: 60, continue_on_failure: false}]}]},
	charlie: {name: "kg-ptero charlie", egg: "Paper", owner: "owner-charlie@other.test", image: java,
		memory: 1536, cpu: 0, disk: 3072, ports: [26502, 26510, 26511],
		limits: {databases: 1, allocations: 6, backups: 2}},
	delta: {name: "kg-ptero delta suspended", egg: "Bungeecord", owner: "owner.alpha@example.test", image: java,
		memory: 512, cpu: 100, disk: 1024, ports: [26503],
		limits: {databases: 0, allocations: 0, backups: 0}}}}')")
uuid() { jq -r --arg name "$1" '.[$name]' <<<"$servers"; }
installed() {
	local sql='SELECT COUNT(*) FROM servers WHERE status IS NULL'
	[[ $(docker exec "$run-db" mariadb -uroot -p"$db_password" -N panel -e "$sql") == 4 ]]
}
wait_for 'the four servers to be installed' 180 installed
for name in alpha bravo charlie delta; do
	wait_for "the folder of $name" 60 test -d "$volumes/$(uuid "$name")"
	python3 "$here/tree.py" fill "$name" "$volumes/$(uuid "$name")"
	find "$volumes/$(uuid "$name")" -mindepth 1 -exec chown -h 988:988 {} +
done
seed suspend "{\"uuid\":\"$(uuid delta)\"}" >/dev/null
[[ -z $(docker ps -q --filter "network=$run-wings") ]] || die 'a server runs on the source'
ok 'filled, off, and the fourth suspended'

# Its own queued jobs, such as the mail after an install, write to its database when they run.
# The jobs it has queued, such as mail. Its worker is stopped from here on, so that none of them
# writes to its database meanwhile, and whatever it is made to queue stays to be seen.
queued() {
	local key all=lrange
	for key in $(docker exec "$run-redis" redis-cli --scan --pattern '*queues:*' | grep -v ':notify$' | sort); do
		all=lrange
		[[ $(docker exec "$run-redis" redis-cli type "$key") == list ]] || all=zrange
		echo "$key"
		docker exec "$run-redis" redis-cli "$all" "$key" 0 -1
	done
}

step 'what the source holds now'
# Stopping one that is not running fails, so its state is what counts.
said=$(docker exec "$run-panel" supervisorctl stop queue-worker 2>&1) || true
state=$(docker exec "$run-panel" supervisorctl status queue-worker 2>&1) || true
[[ $state == *STOPPED* ]] || die "its queue worker is not stopped: $said / $state"
queued >"$work/queue.before"
python3 "$here/tree.py" manifest "$volumes" >"$work/volumes.before"
python3 "$here/database.py" dump "$run-db" "$work/database.before"
docker exec "$run-panel" sh -c ': >/var/log/nginx/e2e.log'
sftp_auths() { docker logs "$run-wings" 2>&1 | grep -c 'validating credentials for SFTP' || true; }
[[ $(sftp_auths) == 0 ]] || die 'someone signed in over SFTP already'
ok "$(wc -l <"$work/volumes.before") entries in its volumes, and its database"

step 'a fresh Kurogane with a node'
wait_for 'PostgreSQL' 60 docker exec "$run-pg" pg_isready -h 127.0.0.1 -U postgres
docker exec "$run-pg" psql -U postgres -v ON_ERROR_STOP=1 -qc "CREATE DATABASE $database"
# Everything that either may write to a log.
export RUST_LOG=debug
password=$(openssl rand -base64 18)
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
# Not 26511, which charlie has there: it has to get the lowest free one.
for ports in 26500-26503 26510 26520; do
	call 201 POST "/admin/nodes/$node/allocations" "{\"ip\":\"127.0.0.1\",\"ports\":\"$ports\"}" >/dev/null
done
enroll "$work/daemon"
start_daemon
ok 'the node is online'

step 'connect'
expect_status() { # status, method, path, body
	call "$@" >/dev/null || die "$2 $3 did not answer $1"
}
migration=$(call 201 POST /admin/migrations "$(jq -nc --arg url "$source_url" --arg api_key "$api_key" \
	--arg password "$source_password" '{$url, $api_key, $password}')")
id=$(jq -r .id <<<"$migration")
[[ $(jq .connected <<<"$migration") == true ]] || die 'not connected'
[[ $(jq -c '[.available[].id] | sort' <<<"$migration") == "$(jq -c '[.[]] | sort' <<<"$servers")" ]] ||
	die "it lists other servers: $(jq -c .available <<<"$migration")"
jq -e --arg delta "$(uuid delta)" '[.available[] | select(.problems != []) | .id] == [$delta]' <<<"$migration" >/dev/null ||
	die "problems are listed for the wrong servers: $(jq -c '[.available[] | {name, problems}]' <<<"$migration")"
ok "four servers listed, one with: $(jq -r '[.available[].problems[]] | join(" ")' <<<"$migration")"
source_node=$(jq -r '.nodes[0].id' <<<"$migration")

step 'the host key'
fingerprint=$(call 200 POST "/admin/migrations/$id/host-key" \
	"{\"source_node_id\":$source_node,\"node_id\":\"$node\"}" | jq -r .fingerprint)
# Wings keeps it as PKCS 8, which ssh-keygen does not read, so only the public half is rewritten.
public=$({
	printf '\0\0\0\x0bssh-ed25519\0\0\0\x20'
	openssl pkey -in "$volumes/.sftp/id_ed25519" -pubout -outform DER | tail -c 32
} | base64 -w 0)
expected=$(ssh-keygen -lf <(echo "ssh-ed25519 $public") | awk '{print $2}')
[[ $fingerprint == "$expected" ]] || die "the panel shows $fingerprint, ssh-keygen $expected"
ok "$fingerprint, as ssh-keygen gives for Wings' key"
# The command the migration page tells an admin to run on the source node, for which Wings'
# network stands here: its localhost is the one of the machine Wings listens on.
wings_pid=$(docker inspect -f '{{.State.Pid}}' "$run-wings")
scanned=$(nsenter -t "$wings_pid" -n sh -c 'ssh-keyscan -p 2022 localhost | ssh-keygen -lf -' | awk '{print $2}')
if [[ $scanned == "$fingerprint" ]]; then
	ok "the page's ssh-keyscan command prints $scanned"
else
	bad "the page's ssh-keyscan command prints ${scanned:-nothing}, not $fingerprint"
fi

copy_body() { # fingerprint, names..., with the limits of those in $limits
	local print=$1
	shift
	jq -nc --arg node_id "$node" --arg fingerprint "$print" --argjson limits "${limits:-null}" \
		--argjson all "$servers" '{$node_id, $fingerprint, time_zone: "Europe/London",
		servers: [$ARGS.positional[] as $name | {source_id: $all[$name], accept_running: false}
			+ if $limits[$name] then {limits: $limits[$name]} else {} end]}' --args "$@"
}
my_servers() { get '/servers?limit=100' | jq '.items | length'; }
no_servers() { [[ $(my_servers) == 0 ]]; }
nothing_left() { # why, server ids
	local why=$1 one
	shift
	wait_for "the servers to be gone $why" 120 no_servers
	for one in "$@"; do
		gone_from_node() { [[ -z $(find "$work/daemon" -path "*$one*") ]]; }
		wait_for "the files of $one to be gone $why" 60 gone_from_node
	done
	[[ -z $(containers) ]] || die "containers are left $why"
	[[ -z $(find "$work/daemon/servers" -type f) ]] || die "files are left $why: $(find "$work/daemon/servers" -type f | head)"
	[[ $(get "/admin/nodes/$node/allocations?limit=100" | jq '[.items[] | select(.server_id)] | length') == 0 ]] ||
		die "ports are still taken $why"
}
item() { get "/admin/migrations/$id" | jq -c --arg id "$1" '.servers[] | select(.id == $id)'; }
ended() { [[ $(item "$1" | jq -r .status) == @(done|failed|cancelled) ]]; }
links='[]'
keep_links() { links=$(jq -c --argjson more "$(jq -c .links <<<"$1")" '. + $more' <<<"$links"); }

step 'the suspended server'
reply=$(call 409 POST "/admin/migrations/$id/servers" "$(copy_body "$fingerprint" alpha delta)") ||
	die 'it was not refused'
[[ $(jq -r .detail <<<"$reply") == *suspended* ]] || die "refused for another reason: $reply"
[[ $(get "/admin/migrations/$id" | jq '.servers | length') == 0 && $(my_servers) == 0 ]] ||
	die 'the refusal left something'
ok "409: $(jq -r .detail <<<"$reply")"

step 'a server without a CPU limit'
reply=$(call 422 POST "/admin/migrations/$id/servers" "$(copy_body "$fingerprint" alpha charlie)") ||
	die 'no limits were asked for'
[[ $(jq -c '[.errors[].field]' <<<"$reply") == '["servers.1.limits.cpu_percent"]' ]] || die "$reply"
[[ $(get "/admin/migrations/$id" | jq '.servers | length') == 0 && $(my_servers) == 0 ]] ||
	die 'the refusal left something'
ok '422 for servers.1.limits.cpu_percent'

step 'a wrong fingerprint'
wrong=SHA256:$(openssl rand -base64 32 | tr -d '=')
[[ $wrong != "$fingerprint" ]]
reply=$(call 202 POST "/admin/migrations/$id/servers" "$(copy_body "$wrong" alpha)") || die 'not taken'
keep_links "$reply"
copy_id=$(jq -r '.servers[0].id' <<<"$reply")
wait_for 'the copy to fail' 90 ended "$copy_id"
failed=$(item "$copy_id")
[[ $(jq -r .status <<<"$failed") == failed && $(jq -r .error <<<"$failed") == *'host key'* ]] || die "$failed"
nothing_left 'after a wrong fingerprint'
[[ $(sftp_auths) == 0 ]] || die 'the password was sent to a server with another key'
ok "failed, nothing left, no sign-in tried: $(jq -r .error <<<"$failed")"

step 'a copy cancelled half way'
reply=$(call 202 POST "/admin/migrations/$id/servers" "$(copy_body "$fingerprint" alpha)") || die 'not taken'
keep_links "$reply"
copy_id=$(jq -r '.servers[0].id' <<<"$reply")
half=
for _ in $(seq 2400); do
	now=$(item "$copy_id")
	[[ $(jq -r .status <<<"$now") == @(waiting|copying) ]] || die "it ended before it was half way: $now"
	if (($(jq .progress <<<"$now") >= 20)); then
		half=$(jq .progress <<<"$now")
		cancelled_server=$(jq -r .server_id <<<"$now")
		break
	fi
	sleep 0.05
done
[[ -n $half ]] || die 'no progress was seen'
staged=$(du -sb "$work/daemon/servers/.staging" | cut -f1)
((staged > 50 * 1024 * 1024)) || die "only $staged bytes had arrived"
expect_status 202 POST "/admin/migrations/$id/servers/$copy_id/cancel"
wait_for 'the copy to be cancelled' 90 ended "$copy_id"
[[ $(item "$copy_id" | jq -r .status) == cancelled ]] || die "$(item "$copy_id")"
nothing_left 'after a cancel' "$cancelled_server"
[[ $(item "$copy_id" | jq -r .server_id) == null ]] || die "it still names a server: $(item "$copy_id")"
ok "cancelled at $half % with $staged bytes staged; no server, files, container or port left"

step 'copy the three'
limits='{"charlie":{"memory_bytes":1610612736,"cpu_percent":150,"disk_bytes":3221225472}}'
reply=$(call 202 POST "/admin/migrations/$id/servers" "$(copy_body "$fingerprint" alpha bravo charlie)") ||
	die 'not taken'
keep_links "$reply"
for copy_id in $(jq -r '.servers[].id' <<<"$reply"); do
	wait_for 'a copy to end' 900 ended "$copy_id"
done
copies=$(get "/admin/migrations/$id" | jq -c '[.servers[] | select(.status == "done")]')
jq -r '.[] | "\(.name): \(.status), progress \(.progress)", (.notes[] | "  note: \(.)")' <<<"$copies"
[[ $(jq length <<<"$copies") == 3 ]] || die "not all are done: $(get "/admin/migrations/$id" | jq -c .servers)"
of() { jq -r --arg source "$(uuid "$1")" ".[] | select(.source_id == \$source) | $2" <<<"$copies"; }
for name in alpha bravo charlie; do
	declare "id_$name=$(of "$name" .server_id)"
done
wait_for 'the three to be offline' 60 eval '[[ $(get "/servers?limit=100" | jq "[.items[] | select(.status.state == \"offline\")] | length") == 3 ]]'
[[ $(my_servers) == 3 && -z $(containers --filter status=running) ]] || die 'there are other servers, or one runs'
ok 'three servers, offline'

step 'every file'
has_note() { # server, text
	of "$1" '.notes[]' | grep -qF -- "$2"
}
for name in alpha bravo charlie; do
	server_id=id_$name
	python3 "$here/tree.py" manifest "$volumes/$(uuid "$name")" >"$work/$name.source"
	python3 "$here/tree.py" manifest "$work/daemon/servers/${!server_id}" >"$work/$name.copy"
	denylist=
	[[ $name != alpha ]] || denylist=--denylist
	echo "$name:"
	if excluded=$(python3 "$here/tree.py" compare "$work/$name.source" "$work/$name.copy" $denylist); then
		ok "$name has the same SHA-256, modes, times and folders"
	else
		bad "the files of $name differ"
	fi
	jq -r '.link // [] | .[]' <<<"$excluded" | while read -r path; do
		has_note "$name" "$path: left out, because it is a link" || echo "$path"
	done >"$work/unnoted"
	[[ ! -s $work/unnoted ]] || bad "$name: no note for the links $(tr '\n' ' ' <"$work/unnoted")"
	case $name in
	alpha) has_note alpha 'Files that its egg hides are not copied.' || bad 'no note for the hidden files' ;;
	bravo) has_note bravo 'left out, because its name is not UTF-8' || bad 'no note for the name that is not UTF-8' ;;
	esac
done
wrong_owner=$(find "$work/daemon/servers/$id_alpha" "$work/daemon/servers/$id_bravo" "$work/daemon/servers/$id_charlie" \
	! -uid "${container_user%:*}" -print -quit)
[[ -z $wrong_owner ]] || bad "not the container user's: $wrong_owner"

same() { # what, expected JSON, actual JSON
	if jq -en --argjson a "$2" --argjson b "$3" '$a == $b' >/dev/null; then
		ok "$1: $(jq -c . <<<"$3")"
	else
		bad "$1: expected $(jq -cS . <<<"$2"), got $(jq -cS . <<<"$3")"
	fi
}

step 'names, owners, members and accounts'
# Without this, matching without regard to case would not be tried.
[[ $(docker exec "$run-db" mariadb -uroot -p"$db_password" -N panel \
	-e "SELECT COUNT(*) FROM users WHERE BINARY email = 'E2E-Admin@Example.Test'") == 1 ]] ||
	die 'the source did not keep the case of an address'
users=$(get '/admin/users?limit=100')
same 'accounts: nobody new is an admin, and the matching address got no second one' \
	'[["e2e-admin","e2e-admin@example.test",true],["member","member@third.test",false],["owner.alpha","owner.alpha@example.test",false],["ownercharlie","owner-charlie@other.test",false]]' \
	"$(jq -c '[.items[].user | [.username, (.email | ascii_downcase), .is_admin]] | sort' <<<"$users")"
same 'a link for each new account' '["member","owner.alpha","ownercharlie"]' "$(jq -c '[.[].username] | sort' <<<"$links")"
jq -e --arg origin "$origin" 'all(.[]; .url | startswith($origin + "/reset-password#"))' <<<"$links" >/dev/null ||
	bad 'a link is not one to set a password'
declare -A owners=([alpha]=owner.alpha [bravo]=e2e-admin [charlie]=ownercharlie)
declare -A names=([alpha]='kg-ptero alpha' [bravo]='kg-ptero bravo ünï 🎮' [charlie]='kg-ptero charlie')
few_here='["activity.read","backups.create","backups.read","console.read","console.write","databases.read",
	"files.read","network.read","power.kill","power.start","power.stop","schedules.read","server.rename","startup.read"]'
for name in alpha bravo charlie; do
	server_id=id_$name
	at=/servers/${!server_id}
	members=$(get "$at/members")
	same "$name's name" "\"${names[$name]}\"" "$(get "$at" | jq .name)"
	same "$name's owner" "\"${owners[$name]}\"" "$(jq '.[] | select(.is_owner).username' <<<"$members")"
	want='[]'
	[[ $name != alpha ]] || want=$(jq -c '[["member", (. | sort)]]' <<<"$few_here")
	same "$name's members" "$want" "$(jq -c '[.[] | select(.is_owner | not) | [.username, (.permissions | sort)]]' <<<"$members")"
done
for dropped in file.create file.update allocation.update database.view_password schedule.create user.read; do
	of alpha '.notes[]' | grep -F 'which has no equal here' | grep -qwF "$dropped" ||
		bad "no note says that $dropped is dropped"
done

step 'schedules'
same "bravo's schedules, paused" \
	'[{"name":"nightly","cron":"15 4 1 7 *","time_zone":"Europe/London","enabled":false,"next_at":null,
	   "tasks":[{"kind":"command","value":"say backing up","delay_seconds":0},
	            {"kind":"power","value":"restart","delay_seconds":30},
	            {"kind":"backup","value":"nightly","delay_seconds":60}]}]' \
	"$(get "/servers/$id_bravo/schedules" | jq -c '(.items? // .) | map({name, cron, time_zone, enabled, next_at, tasks})')"
for lost in 'only when online' 'continue on failure' "a backup's ignored files" 'are paused'; do
	has_note bravo "$lost" || bad "no note about: $lost"
done
same 'no schedules elsewhere' '[0,0]' "[$(get "/servers/$id_alpha/schedules" | jq '(.items? // .) | length'),$(get "/servers/$id_charlie/schedules" | jq '(.items? // .) | length')]"

step 'ports and limits'
ports() { get "/servers/$1/ports" | jq -c '{limit, ports: [.items[] | [.port, .note, .primary]] | sort}'; }
same "alpha's ports" '{"limit":2,"ports":[[26500,"",true]]}' "$(ports "$id_alpha")"
same "bravo's ports" '{"limit":0,"ports":[[26501,"",true]]}' "$(ports "$id_bravo")"
# 26511 is not on the node, so it gets the lowest free one.
same "charlie's ports" '{"limit":5,"ports":[[26502,"game",true],[26503,"rcon",false],[26510,"query port",false]]}' \
	"$(ports "$id_charlie")"
has_note charlie 'Port 26511 is taken here, so it is 26503 now.' || bad 'no note about the port'
declare -A resources=([alpha]='[1073741824,100,4294967296]' [bravo]='[805306368,250,2147483648]' [charlie]='[1610612736,150,3221225472]')
declare -A features=([alpha]='[2,5]' [bravo]='[0,0]' [charlie]='[1,2]')
for name in alpha bravo charlie; do
	server_id=id_$name
	at=/servers/${!server_id}
	same "$name's memory, CPU and disk" "${resources[$name]}" \
		"$(get "$at" | jq -c '.limits | [.memory_bytes, .cpu_percent, .disk_bytes]')"
	same "$name's limits on databases and backups" "${features[$name]}" \
		"[$(get "$at/databases" | jq .limit),$(get "$at/backup-settings" | jq .limit)]"
done

step 'startup and variables'
startup() { get "/servers/$1/startup" | jq -c '{image, command, variables: (.variables | map({(.key): .value}) | add)}'; }
same "alpha's startup" "$(jq -nc --arg image "$game_image" '{$image, command: "sh server.sh",
	variables: {GREETING: "hello from the source", TICKS: "42", HIDDEN_TOKEN: "only-admins"}}')" "$(startup "$id_alpha")"
same "bravo's startup, with its own command" "$(jq -nc --arg command "$bungee_command" \
	'{image: "ghcr.io/pterodactyl/yolks:java_21", $command,
	  variables: {BUNGEE_VERSION: "1234", SERVER_JARFILE: "proxy.jar", EULA: "false"}}')" "$(startup "$id_bravo")"
source_variables=$(docker exec "$run-db" mariadb -uroot -p"$db_password" -N panel -e "
	SELECT v.env_variable, sv.variable_value FROM server_variables sv
	JOIN egg_variables v ON v.id = sv.variable_id JOIN servers s ON s.id = sv.server_id
	WHERE s.uuid = '$(uuid charlie)'" | jq -Rnc '[inputs | split("\t") | {(.[0]): (.[1] // "")}] | add')
# Both eggs have the eula feature: Kurogane asks for that answer itself and starts with no.
same "charlie's variables, as in the source's database, and the EULA to accept" \
	"$(jq -c '. + {EULA: "false"}' <<<"$source_variables")" "$(startup "$id_charlie" | jq -c .variables)"
for name in bravo charlie; do
	has_note "$name" "Set EULA in the server's settings before you start it." || bad "$name: no note about the EULA"
done

step 'the source was only read'
python3 "$here/tree.py" manifest "$volumes" >"$work/volumes.after"
if diff "$work/volumes.before" "$work/volumes.after" >"$work/volumes.diff"; then
	ok "all $(wc -l <"$work/volumes.after") entries of its volumes have the same content, mode, owner and time"
else
	bad "its volumes changed: $(head -c 2000 "$work/volumes.diff")"
fi
queued >"$work/queue.after"
if cmp -s "$work/queue.before" "$work/queue.after"; then
	ok 'it was made to queue nothing'
else
	bad 'its queue of jobs changed'
fi
python3 "$here/database.py" dump "$run-db" "$work/database.after"
if python3 "$here/database.py" compare "$work/database.before" "$work/database.after" "$key_identifier"; then
	ok 'no other change in its database, and no new activity'
else
	bad 'its database changed'
fi
docker exec "$run-panel" cat /var/log/nginx/e2e.log >"$work/requests"
# Wings asks too, to check the SFTP password.
kurogane_asked=$(awk -v from="$net.1" '$1 == from' "$work/requests")
[[ -n $kurogane_asked ]] || die 'no request of Kurogane was noted'
others=$(grep -vE '"GET ' <<<"$kurogane_asked" || true)
[[ -z $others ]] || bad "not only GET requests: $others"
logged=$(grep -E '/files/(contents|download)|/backups/[^ ]*/download' <<<"$kurogane_asked" || true)
[[ -z $logged ]] || bad "a request that the source notes: $logged"
ok "$(wc -l <<<"$kurogane_asked") requests of Kurogane to the other panel; methods: $(awk '{print $6}' <<<"$kurogane_asked" | sort -u | tr -d '"' | tr '\n' ' ')"
(($(sftp_auths) > 0)) || die 'Wings noted no SFTP sign-in, so the check after the wrong fingerprint proved nothing'

step 'a copied server starts'
server=$id_alpha
power start
wait_server running 120
console "$work/start.jsonl" '' --for 3
jq -se 'any(.[]; .text == "Done (hello from the source 42 only-admins)")' "$work/start.jsonl" >/dev/null ||
	bad "it did not print its variables: $(head -c 600 "$work/start.jsonl")"
send hello 'got hello'
ok 'running, with its variables, and it answers'
power stop
wait_server offline 60

step 'the key and the password'
docker exec "$run-pg" pg_dump -U postgres --inserts "$database" >"$work/kurogane.sql"
grep -q 'INSERT INTO public.migrations' "$work/kurogane.sql" || die 'the dump holds no migration'
# The logs are coloured, which would split the level from its spaces.
for name in panel daemon; do
	sed 's/\x1b\[[0-9;]*m//g' "$work/$name.log" >"$work/$name.plain"
done
# Without its identifier too: the secret part of the key alone would do harm with it.
for secret in "$api_key" "${api_key: -32}" "$source_password" "$(printf %s "$source_password" | base64)"; do
	for file in "$work"/{panel,daemon}.{log,plain} "$work/kurogane.sql"; do
		! grep -qF -- "$secret" "$file" || bad "the key or the password is in $(basename "$file")"
	done
done
for link in $(jq -r '.[].url | split("#")[1]' <<<"$links"); do
	! grep -qF -- "$link" "$work"/{panel,daemon}.plain || bad 'a link is in a log'
done
grep -q ' DEBUG ' "$work/panel.plain" && grep -q ' DEBUG ' "$work/daemon.plain" || die 'the logs are not at debug level'
ok "searched $(wc -l <"$work/panel.log") lines of the panel's log, $(wc -l <"$work/daemon.log") of the daemon's and Kurogane's database"
expect_status 204 DELETE "/admin/migrations/$id"
ok 'the connection is forgotten'

stop_daemon
if ((${#failures[@]})); then
	printf 'FAILED: %s\n' "${failures[@]}" >&2
	die "${#failures[@]} checks failed"
fi
echo 'PASSED'
