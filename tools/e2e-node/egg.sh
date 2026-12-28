# shellcheck shell=bash
# Milestone 4 for real: an egg of our own is imported, installs a system package once an admin
# allows root for it, and serves while its settings and its template change. Sourced by
# tools/e2e-node.sh --fast once its own server is deleted, and uses its helpers and variables.

job_fails() { # job, seconds
	local deadline=$((SECONDS + $2)) status
	while :; do
		status=$(get "/jobs/$1" | jq -r .status)
		[[ $status != failed ]] || return 0
		[[ $status != succeeded ]] || die 'the job succeeded, and it had to fail'
		((SECONDS < deadline)) || die "the job is still $status after $2 s"
		sleep 1
	done
}
said() { # output of console, the whole line
	jq -se --arg line "$2" 'any(.[]; .text == $line)' "$1" >/dev/null ||
		die "no line '$2' in the console: $(jq -r '.text // empty' "$1" | tail -n 30)"
}
# The lines after a sequence number, as they are now.
lines_after() { # output file, sequence number
	console "$1" "?after=$2" --for 3
}
save() { # expected status, template, YAML, accept_root
	call "$1" PUT "/admin/templates/$2" \
		"$(jq -nc --arg yaml "$3" --argjson accept_root "$4" '{$yaml, $accept_root}')"
}
upgrade() { call 200 POST "/servers/$server/upgrade" "{\"template_id\":\"$1\"}" >/dev/null; }
reinstall() { call 202 POST "/servers/$server/reinstall" '{"name":"e2e-egg"}' | jq -r .job.id; }
config_files_hold() { # name, edition
	python3 tools/e2e-node/check-config.py "$server_files" "$game_port" "$1" "$2" ||
		die 'the config files are not as they should be'
}
# Stops and starts, leaving what the new run printed in `run.jsonl`.
start_again() {
	local last
	last=$(snapshot)
	power stop
	wait_server offline 90
	power start
	wait_server running "$start_time"
	lines_after "$work/run.jsonl" "$last"
}

step 'import an egg'
# An egg holds these members of `config` as text.
egg=$(jq -c --rawfile script tools/e2e-node/egg-install.sh \
	'.scripts.installation.script = $script
	 | .config.files |= tojson | .config.startup |= tojson | .config.logs |= tojson' \
	tools/e2e-node/egg.json)
templates_before=$(get '/admin/templates?limit=100' | jq '.items | length')
import=$(call 200 POST /admin/templates/import-egg "$(jq -nc --arg egg "$egg" '{$egg}')")
[[ $(jq -r .format <<<"$import") == PTDL_v2 ]] || die "another format: $(jq -c .format <<<"$import")"
jq -e '.report | length > 0 and all(.[]; .outcome | IN("converted", "review", "dropped"))' \
	<<<"$import" >/dev/null || die "no report: $(jq -c .report <<<"$import")"
yaml=$(jq -r .yaml <<<"$import")
! grep -qE '^ +root:' <<<"$yaml" || die 'the importer turned the root install on'
[[ $(get '/admin/templates?limit=100' | jq '.items | length') == "$templates_before" ]] ||
	die 'importing stored a template'
created=$(call 201 POST /admin/templates "$(jq -nc --arg yaml "$yaml" '{$yaml, source: "egg"}')")
first=$(jq -r .template.id <<<"$created")
yaml=$(jq -r .yaml <<<"$created")
ok "imported: $(jq -r '[.report[].outcome] | group_by(.) | map("\(length) \(.[0])") | join(", ")' <<<"$import")"

step 'an install that needs root, without it'
# Has to reach the config files and the program as these characters.
egg_name='$(touch pwned) `touch pwned`'
body=$(jq -nc --arg template "$first" --arg node "$node" --arg name "$egg_name" \
	--arg probe "$link_local/$probe_port" --argjson memory "$memory" --argjson disk "$disk" \
	--argjson port "$game_port" \
	'{name: "e2e-egg", template_id: $template, node_id: $node, port: $port,
	  variables: {SERVER_NAME: $name, PROBE: $probe},
	  limits: {memory_bytes: $memory, cpu_percent: 100, disk_bytes: $disk}}')
reply=$(call 202 POST /servers "$body")
server=$(jq -r .server.id <<<"$reply")
job_fails "$(jq -r .job.id <<<"$reply")" "$install_time"
wait_server install_failed
console "$work/plain.jsonl" '' --for 3
said "$work/plain.jsonl" "install uid ${container_user%:*}"
jq -se 'any(.[]; .text // "" | test("superuser"))' "$work/plain.jsonl" >/dev/null ||
	die 'it did not fail for want of root'
ok 'the install failed as the container user'

step 'turn the root install on'
rooted=$(sed 's/^install:$/install:\n  root: true/' <<<"$yaml")
grep -qx '  root: true' <<<"$rooted" || die "no install section to add root to: $yaml"
save 422 "$first" "$rooted" false | jq -e '[.errors[].field] == ["accept_root"]' >/dev/null ||
	die 'root was not held back for the admin to accept'
second=$(save 200 "$first" "$rooted" true | jq -r .template.id)
job_fails "$(reinstall)" "$install_time"
ok 'the server, not upgraded, still installs without root'
last=$(snapshot)
upgrade "$second"
job_succeeds "$(reinstall)" "$install_time"
# It was made to run, and only now has an install succeeded, so the panel starts it.
wait_server running "$start_time"
lines_after "$work/root.jsonl" "$last"
# CHOWN, DAC_OVERRIDE, FOWNER, SETGID and SETUID, and nothing else.
for fact in 'uid 0' 'CapEff: 00000000000000cb' 'NoNewPrivs: 1' 'Seccomp: 2' 'link-local blocked'; do
	said "$work/root.jsonl" "install $fact"
done
ok 'installed as root, with five capabilities and no way to a link-local address'

step 'the server of a root install'
inspect=$(docker inspect "$(game_container)" | jq '.[0]')
check 'does not run as root' '.Config.User == $user and .HostConfig.Privileged == false'
check 'has no capabilities and a read-only root' \
	'(.HostConfig.CapDrop | index("ALL")) != null and (.HostConfig.CapAdd // []) == []
	 and .HostConfig.ReadonlyRootfs == true'
[[ $(docker exec "$(game_container)" id -u) == "${container_user%:*}" ]] || die 'another user runs in it'
server_files=$(jq -r '.Mounts[] | select(.RW and .Type != "tmpfs").Source' <<<"$inspect")
[[ $(cat "$server_files/package.txt") == 'from a system package' ]] || die 'the package left nothing'
[[ -e $server_files/setuid-tool && -d $server_files/setgid-directory ]] || die 'the install is incomplete'
loose=$(find "$server_files" \( ! -user "${container_user%:*}" -o -perm /6000 \))
[[ -z $loose ]] || die "not the container user's, or setuid or setgid: $loose"
ok 'what root left belongs to the container user, without setuid or setgid bits'

said "$work/root.jsonl" "args: first-edition $game_port $egg_name"
said "$work/root.jsonl" "name: $egg_name"
said "$work/root.jsonl" 'ip: 0.0.0.0'
config_files_hold "$egg_name" first-edition
[[ -z $(find "$server_files" -name 'pwned*') ]] || die 'a value was run as a command'
! docker exec "$(game_container)" sh -c 'ls /tmp/pwned* >/dev/null 2>&1' || die 'a value was run as a command'
ok 'every config parser set its keys, and the value stayed text'

step 'settings and template changes while it runs'
before=$(identity)
renamed='renamed $(touch pwned)'
call 200 PATCH "/servers/$server/startup" \
	"$(jq -nc --arg name "$renamed" '{variables: {SERVER_NAME: $name}}')" >/dev/null
later=${rooted//first-edition/second-edition}
third=$(save 200 "$second" "$later" true | jq -r .template.id)
sleep 5
[[ $(identity) == "$before" ]] || die 'the running server was restarted'
config_files_hold "$egg_name" first-edition
get "/servers/$server/startup" | jq -e --arg third "$third" \
	'.template_version == 2 and .latest_template_id == $third and (.command | contains("first-edition"))' \
	>/dev/null || die 'saving the template moved the server'
ok 'the running server was left alone'

last=$(snapshot)
send crash 'Crashing'
wait_server crashed 30
wait_server running 60
lines_after "$work/run.jsonl" "$last"
said "$work/run.jsonl" "args: first-edition $game_port $renamed"
config_files_hold "$renamed" first-edition
ok 'the restart after a crash took the new value and the old template'

stop_process "$panel_pid"
panel_pid=
stop_daemon
start_panel
start_daemon
wait_server running 60
start_again
said "$work/run.jsonl" "args: first-edition $game_port $renamed"
config_files_hold "$renamed" first-edition
ok 'still the old version after the panel and the daemon restarted'

step 'upgrade'
before=$(identity)
upgrade "$third"
sleep 5
[[ $(identity) == "$before" ]] || die 'the upgrade restarted the server'
config_files_hold "$renamed" first-edition
start_again
said "$work/run.jsonl" "args: second-edition $game_port $renamed"
config_files_hold "$renamed" second-edition
ok 'the new version applies from the next start'

call 409 DELETE "/admin/templates/$third" | jq -e '.code == "template_in_use"' >/dev/null ||
	die 'a template in use was not refused as such'
job_succeeds "$(call 202 DELETE "/servers/$server" '{"name":"e2e-egg"}' | jq -r .job.id)" 120
call 204 DELETE "/admin/templates/$third" >/dev/null
[[ -z $(containers) ]] || die "containers are left: $(containers)"
[[ ! -e $server_files ]] || die "files are left in $server_files"
ok 'the server and its template are gone'
