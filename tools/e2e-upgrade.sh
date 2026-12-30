#!/usr/bin/env bash
# Upgrades a panel and its node from an earlier build, for real, and goes back again.
#
#   tools/e2e-upgrade.sh OLD_REF_OR_IMAGE NEW_IMAGE
#
# OLD is a commit, which is built here, or a panel image. NEW is an image that is built already.
#
# The old panel runs with Compose. The node is a throwaway machine in a privileged container: a
# Debian with systemd, on which deploy/install-node.sh installs Docker and the old daemon. A game
# server runs there while the panel is upgraded as docs/upgrade.md says, the daemon is updated with
# `sudo akagane update`, and both are taken back to the old build from a backup.
#
# It needs Docker, git, curl, jq, python3 and Node 22 or newer, and downloads Docker for the node.
# It makes only things named after E2E_UPGRADE_PREFIX and removes them again.
# E2E_UPGRADE_PORT picks the panel's port on 127.0.0.1; the next one is used too.
set -euo pipefail
cd "$(dirname "$0")/.."

[[ $# == 2 ]] || {
	echo "usage: $0 OLD_REF_OR_IMAGE NEW_IMAGE" >&2
	exit 2
}
old=$1
new_image=$2

. tools/e2e-node/common.sh

for tool in git curl jq python3 node docker; do
	command -v "$tool" >/dev/null || die "$tool is not installed"
done
docker image inspect "$new_image" >/dev/null 2>&1 || die "there is no image $new_image"

run=${E2E_UPGRADE_PREFIX:-kg-e2e-upgrade}-$$
http_port=${E2E_UPGRADE_PORT:-8161}
node_port=$((http_port + 1))
game_port=25660
game_image=$run-game:latest
node_machine=$run-node
work=$(mktemp -d)
url=http://127.0.0.1:$http_port
origin=http://localhost:$http_port
cookie=
server=
panel_pid=
daemon_pid=
old_built=

export KUROGANE_PORT=$http_port KUROGANE_PUBLIC_URL=$origin
# The node is on the panel's Compose network, where the panel is called `panel`.
export KUROGANE_NODE_PORT=$node_port KUROGANE_NODE_BIND=127.0.0.1 KUROGANE_NODE_ADDRESS=panel:$node_port

old_files=()
new_files=(-f "$work/new.yaml")
old_compose() { docker compose -p "$run" "${old_files[@]}" "$@"; }
new_compose() { docker compose -p "$run" "${new_files[@]}" "$@"; }
on_node() { docker exec -i "$node_machine" "$@"; }

cleanup() {
	local status=$?
	set +e
	if [[ $status -ne 0 ]]; then
		echo '--- panel log ---' >&2
		new_compose logs --tail 60 panel >&2
		echo '--- daemon log ---' >&2
		on_node journalctl -u akagane -n 60 --no-pager >&2 </dev/null
	fi
	docker rm -f -v "$node_machine" >/dev/null 2>&1
	docker volume rm "$run-node-docker" "$run-node-containerd" >/dev/null 2>&1
	[[ ! -f $work/new.yaml ]] || new_compose down --volumes --remove-orphans >/dev/null 2>&1
	docker image rm "$run-node-image" "$game_image" >/dev/null 2>&1
	[[ -z $old_built ]] || docker image rm "$run-old" >/dev/null 2>&1
	rm -rf "$work"
	exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

step "the old build: $old"
if commit=$(git rev-parse --verify -q "$old^{commit}"); then
	mkdir "$work/old"
	git archive "$commit" | tar -x -C "$work/old"
	docker build -q -t "$run-old" -f "$work/old/deploy/Dockerfile" "$work/old" >/dev/null
	old_built=yes
	# Installed from a checkout, as installations were before the releases.
	printf 'services:\n  panel:\n    image: %s\n' "$run-old" >"$work/old.yaml"
	old_files=(-f "$work/old/deploy/compose.yaml" -f "$work/old.yaml")
	unit=$work/old/deploy/akagane.service
else
	docker image inspect "$old" >/dev/null 2>&1 || docker pull -q "$old"
	tools/release.sh compose "$old" >"$work/old.yaml"
	old_files=(-f "$work/old.yaml")
	unit=deploy/akagane.service
fi
tools/release.sh compose "$new_image" >"$work/new.yaml"
old_compose up -d --no-build --wait --wait-timeout 300

step 'an admin with two-factor, and a template'
password=$(head -c 18 /dev/urandom | base64)
printf '%s\n' "$password" | old_compose exec -T panel kurogane admin create \
	--username e2e-admin --email e2e-admin@example.test --password-stdin >/dev/null
sql() { new_compose exec -T db psql -U kurogane -d kurogane -v ON_ERROR_STOP=1 -tA "$@"; }
definition=$(jq -c --rawfile script tools/e2e-node/tiny-install.sh --arg image "$game_image" \
	'.install.script = $script | .install.image = $image | .images = [["Debian", $image]]' \
	tools/e2e-node/tiny-template.json)
sql -q -v definition="$definition" <<-'SQL'
	INSERT INTO templates (id, slug, version, source, definition)
	VALUES (gen_random_uuid(), 'e2e-tiny', 1, 'native', :'definition'::jsonb);
SQL
cookie=$(sign_in e2e-admin "$password")
set_up_two_factor "$password"
cookie=$(sign_in e2e-admin "$password" "$recovery_code")
[[ -n $cookie ]] || die 'no session'

step 'a machine for the node, and the old daemon on it'
docker build -q -t "$run-node-image" - >/dev/null <<-'DOCKERFILE'
	FROM debian:13.8-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
	RUN apt-get update && apt-get install -y --no-install-recommends systemd systemd-sysv sudo ca-certificates curl
	STOPSIGNAL SIGRTMIN+3
	CMD ["/sbin/init"]
DOCKERFILE
docker run -d --name "$node_machine" --hostname node --privileged --cgroupns private \
	--network "${run}_default" --tmpfs /run --tmpfs /run/lock \
	-v "$run-node-docker:/var/lib/docker" -v "$run-node-containerd:/var/lib/containerd" \
	"$run-node-image" >/dev/null
wait_for 'systemd on the node' 60 on_node test -d /run/systemd/system
arch=$(uname -m)
daemon_in() { # compose function, output file
	docker cp "$("$1" ps -q panel):/usr/local/share/kurogane/daemon/akagane-$arch" "$2"
}
daemon_in old_compose "$work/akagane"
docker cp "$work/akagane" "$node_machine:/root/akagane"
docker cp "$unit" "$node_machine:/root/akagane.service"
docker cp deploy/install-node.sh "$node_machine:/root/install-node.sh"

created=$(call 201 POST /admin/nodes '{"name":"e2e-node","public_address":"127.0.0.1"}')
node=$(jq -r .node.id <<<"$created")
call 201 POST "/admin/nodes/$node/allocations" "{\"ip\":\"127.0.0.1\",\"ports\":\"$game_port\"}" >/dev/null
jq -r .enrollment.token <<<"$created" | on_node bash /root/install-node.sh --install-docker \
	--binary /root/akagane --panel "$(jq -r .enrollment.panel_address <<<"$created")"
wait_for 'the node to be online' 90 node_state_is online
ok 'installed by deploy/install-node.sh and online'
# Game images run what the daemon gives them in STARTUP. This one is small enough to copy over.
docker build -q -t "$game_image" - >/dev/null <<-'DOCKERFILE'
	FROM debian:13.8-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
	CMD ["sh", "-c", "eval \"exec $STARTUP\""]
DOCKERFILE
docker save "$game_image" | on_node docker load -q >/dev/null

step 'a running server with data'
template=$(get '/admin/templates?limit=100' | jq -r '.items[] | select(.slug == "e2e-tiny").id')
reply=$(call 202 POST /servers "$(jq -nc --arg template "$template" --arg node "$node" \
	--argjson port "$game_port" \
	'{name: "e2e", template_id: $template, node_id: $node, port: $port, variables: {},
	  limits: {memory_bytes: 536870912, cpu_percent: 100, disk_bytes: 1073741824}}')")
server=$(jq -r .server.id <<<"$reply")
job_succeeds "$(jq -r .job.id <<<"$reply")" 120
wait_server running 60
printf 'written before the upgrade\n' >"$work/kept.txt"
curl -fsS -X PUT -H "origin: $origin" -H "cookie: $cookie" -H 'content-type: application/octet-stream' \
	-T "$work/kept.txt" "$url/api/v1/servers/$server/files/content?path=/kept.txt" >/dev/null
send list 'players online'
identity() {
	local found
	found=$(on_node docker ps -q --no-trunc --filter label=kurogane.server </dev/null)
	[[ $(wc -w <<<"$found") == 1 ]] || die "expected one running container, found: ${found:-none}"
	on_node docker inspect -f '{{.Id}} {{.State.StartedAt}}' "$found" </dev/null
}
started=$(identity)

survived() { # compose function, what was done
	wait_for 'the node to be online' 90 node_state_is online
	wait_server running 60
	[[ $(identity) == "$started" ]] || die "$2 touched the game server: $started, now $(identity)"
	ok 'the same game server container, never stopped'
	get /account >/dev/null || die "the session did not survive $2"
	wait_for 'a code that was not used' 40 a_new_code_is_due
	[[ -n $(sign_in e2e-admin "$password" "$(totp "$totp_secret")") ]] || die "no sign-in after $2"
	totp_step=$(($(date +%s) / 30))
	ok 'the session and a new sign-in with a two-factor code work'
	[[ $(get "/servers/$server" | jq -r .name) == e2e ]] || die "the server is gone after $2"
	[[ $(curl -fsS -H "cookie: $cookie" "$url/api/v1/servers/$server/files/content?path=/kept.txt") == \
		'written before the upgrade' ]] || die "the file is not as it was after $2"
	ok 'the server and its file are there'
	send "say $(tr ' ' - <<<"$2")" "Server\\] $(tr ' ' - <<<"$2")"
	ok 'a new command was answered'
}
migrations() { sql -c 'SELECT max(version) FROM _sqlx_migrations'; }

step 'back up, as docs/upgrade.md says'
before=$(migrations)
old_compose exec -T db pg_dump -U kurogane -Fc kurogane >"$work/kurogane.dump"
old_compose exec -T panel tar -C /var/lib/kurogane -cf - . >"$work/kurogane-data.tar"

step 'upgrade the panel'
new_compose up -d --wait --wait-timeout 300
after=$(migrations)
((after >= before)) || die "the database went back, from migration $before to $after"
ok "the database went from migration $before to $after"
survived new_compose 'the upgrade'

step 'sudo akagane update on the node'
daemon_in new_compose "$work/akagane.new"
sum() { sha256sum "$1" | cut -d' ' -f1; }
on_node sudo akagane update </dev/null | tee "$work/update.log"
if [[ $(sum "$work/akagane") == $(sum "$work/akagane.new") ]]; then
	echo 'note: both builds have the same daemon, so the update had nothing to replace'
	grep -q 'Nothing changed' "$work/update.log" || die 'it replaced a daemon that was the same'
else
	grep -q '^Updated\.' "$work/update.log" || die 'the daemon was not updated'
fi
[[ $(on_node sha256sum /usr/local/bin/akagane </dev/null | cut -d' ' -f1) == $(sum "$work/akagane.new") ]] ||
	die 'the node does not run the daemon of the new panel'
ok 'the node has the daemon of the new panel'
survived new_compose 'the node update'

step 'go back to the old build from the backup'
new_compose stop panel
new_compose exec -T db dropdb -U kurogane --force kurogane
new_compose exec -T db createdb -U kurogane kurogane
new_compose exec -T db pg_restore -U kurogane -d kurogane --exit-on-error <"$work/kurogane.dump"
old_compose run --rm -T --no-deps --entrypoint tar panel -C /var/lib/kurogane -xf - <"$work/kurogane-data.tar"
old_compose up -d --no-build --wait --wait-timeout 300
[[ $(migrations) == "$before" ]] || die 'the database is not the old one'
on_node sudo akagane update </dev/null
[[ $(on_node sha256sum /usr/local/bin/akagane </dev/null | cut -d' ' -f1) == $(sum "$work/akagane") ]] ||
	die 'the node does not run the old daemon again'
ok 'the old panel and daemon run again'
# The session was made before the backup, so it is in it.
survived old_compose 'going back'

echo PASSED
