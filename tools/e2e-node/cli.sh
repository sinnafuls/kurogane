# shellcheck shell=bash
# Milestone 10: the shirogane command against the real panel, with an API key. Sourced by
# tools/e2e-node.sh while the server runs, and uses its helpers and variables.

# What it stores goes here, and nothing from the caller's environment reaches it.
export XDG_CONFIG_HOME=$work/config
unset SHIROGANE_URL SHIROGANE_KEY NO_COLOR

# Keeps what it prints, to search it for the key at the end.
cli() { "$shirogane" "$@" 2> >(tee -a "$work/cli.log" >&2) | tee -a "$work/cli.log"; }
exits() { # expected code, arguments
	local expected=$1 code=0
	shift
	cli "$@" >/dev/null </dev/null || code=$?
	[[ $code == "$expected" ]] || die "shirogane $*: exit $code, not $expected"
}
state_is() { [[ $(cli server e2e --json | jq -r .status.state) == "$1" ]]; }
followed() { grep -qF -- "$1" "$work/follow.out"; }

step 'the command line client'
key=$(call 201 POST /account/api-keys "$(jq -nc --arg password "$password" \
	'{$password, name: "cli", admin: true, server_ids: null, allowed_ips: [], expires_at: null,
	  permissions: ["console.read", "console.write", "power.start", "power.stop", "power.restart",
	    "power.kill", "backups.read", "backups.create", "backups.download", "backups.restore"]}')" |
	jq -r .key)
exits 1 servers
exits 2 login "$key"
printf '%s\n' "$key" | cli login --url "$url" --key-stdin
[[ $(stat -c %a "$XDG_CONFIG_HOME/shirogane/config.json") == 600 ]] || die 'others may read the key'
ok 'signed in, and the key is stored for its owner only'

[[ $(cli servers --json | jq -r --arg id "$server" '.[] | select(.id == $id).name') == e2e ]] ||
	die 'the server is not listed'
cli servers | grep -q "^e2e .*$server" || die 'the table does not have the server'
[[ $(cli server e2e --json | jq -r .id) == "$server" ]] || die 'not found by name'
[[ $(SHIROGANE_URL=$url SHIROGANE_KEY=$key XDG_CONFIG_HOME=$work/none cli server "$server" --json |
	jq -r .name) == e2e ]] || die 'not found by ID with the variables'
exits 1 server nobody
exits 2 power e2e pause
ok 'servers are listed and found by name and ID'

mkfifo "$work/typed"
"$shirogane" console e2e <"$work/typed" >"$work/follow.out" 2>"$work/follow.err" &
console_pid=$!
exec 9>"$work/typed"
echo 'say cli-typed' >&9
wait_for 'the answer to a typed command' 60 followed cli-typed
cli send e2e 'say cli-sent'
wait_for 'the answer to a sent command' 60 followed cli-sent
cli console e2e --no-follow >"$work/recent.out"
grep -qF cli-sent "$work/recent.out" || die 'the recent lines lack the last answer'
[[ $(cli console e2e --no-follow --json | jq -s 'map(.seq) | length > 0 and . == unique') == true ]] ||
	die 'the lines as JSON are not in order'
ok 'the console follows, takes typed and sent commands, and prints the recent lines'

stop_process "$panel_pid"
panel_pid=
start_panel
wait_for 'the node to reconnect' 90 node_state_is online
wait_server running 60
cli send e2e 'say cli-after-restart'
(wait_for 'the console to come back' 60 followed cli-after-restart) ||
	die "the console did not come back: $(tail -n 20 "$work/follow.err")"
[[ $(grep -c cli-typed "$work/follow.out") == $(grep -c cli-typed "$work/recent.out") ]] ||
	die 'lines were printed again after reconnecting'
if [[ $mode == fast ]]; then
	# From the typed line on: what came before it holds earlier runs, which count from 1 again.
	sed -n '/cli-typed/,$p' "$work/follow.out" | grep '^tick ' |
		awk 'NR > 1 && $2 != last + 1 { exit 1 } { last = $2 }' ||
		die 'lines were lost or repeated across the reconnection'
fi
stop_process "$console_pid"
console_pid=
exec 9>&-
ok 'the console reconnects after the panel restarts, with nothing lost or repeated'

cli power e2e restart --wait --timeout "$start_time"
state_is running || die 'not running after restart --wait'
cli power e2e stop --wait --timeout 90
state_is offline || die 'not offline after stop --wait'
exits 1 power e2e stop
ok 'power waits for the state that follows'

made=$(cli backup create e2e --name cli --wait --timeout 300 --json)
[[ $(jq -r .status <<<"$made") == complete ]] || die "the backup is not complete: $made"
[[ $(cli backup list e2e --json | jq -r '.[] | select(.name == "cli").id') == $(jq -r .id <<<"$made") ]] ||
	die 'the backup is not listed'
(cd "$work" && cli backup download e2e cli)
[[ $(sha256sum "$work/cli.tar.gz" | cut -d' ' -f1) == $(jq -r .sha256 <<<"$made") ]] ||
	die 'the download is not the backup'
exits 1 backup download e2e cli --output "$work/cli.tar.gz"
[[ -z $(find "$work" -maxdepth 1 -name '.shirogane-*') ]] || die 'a partial file is left'
! cli backup restore e2e cli <<<'another' || die 'restored without the server'"'"'s name'
job_succeeds "$(cli backup restore e2e cli --json <<<'e2e' | jq -r .id)" 300
job_succeeds "$(cli backup restore e2e cli --yes --json | jq -r .id)" 300
cli power e2e start --wait --timeout "$start_time"
state_is running || die 'not running after start --wait'
ok 'a backup is made, downloaded, checked and restored'
# So that it does not count against the server's limit later on.
call 204 DELETE "/servers/$server/backups/$(jq -r .id <<<"$made")" >/dev/null

if [[ $mode == fast ]]; then
	# An egg holds these members of `config` as text.
	jq -c --rawfile script tools/e2e-node/egg-install.sh \
		'.scripts.installation.script = $script
		 | .config.files |= tojson | .config.startup |= tojson | .config.logs |= tojson' \
		tools/e2e-node/egg.json >"$work/cli-egg.json"
	templates=$(get '/admin/templates?limit=100' | jq '.items | length')
	cli egg import "$work/cli-egg.json" --dry-run --json |
		jq -e '.template == null and (.report | length > 0)' >/dev/null || die 'no report'
	[[ $(get '/admin/templates?limit=100' | jq '.items | length') == "$templates" ]] ||
		die 'a dry run stored a template'
	imported=$(cli egg import - --json <"$work/cli-egg.json" | jq -r .template.id)
	[[ $(get "/admin/templates/$imported" | jq -r .template.source) == egg ]] || die 'no template'
	# egg.sh imports the same egg.
	call 204 DELETE "/admin/templates/$imported" >/dev/null
	ok 'an egg is reported on and imported'
fi

cli logout
exits 1 servers
! grep -qF "$key" "$work/cli.log" "$work/follow.out" "$work/follow.err" "$work/panel.log" ||
	die 'the key was printed'
ok 'signed out, and the key was never printed'
unset XDG_CONFIG_HOME
