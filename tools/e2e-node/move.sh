# shellcheck shell=bash
# Moving a server for real: to a second daemon and back, with every file and backup compared, and
# two moves that fail and must change nothing. Sourced by tools/e2e-node.sh after backups.sh,
# while the server runs, and uses the helpers and variables of both.

second_env=(env AKAGANE_DOCKER_NETWORK="$run-b" AKAGANE_NAMESPACE="$run-b"
	AKAGANE_CONTAINER_USER="$container_user" AKAGANE_SFTP_LISTEN="127.0.0.1:$((sftp_port + 1))")
first_files=$server_files
second_files=$work/second-node/${server_files#"$work/daemon/"}

second_is() { [[ $(get "/admin/nodes/$second" | jq -r .state) == "$1" ]]; }
nothing_left_over() {
	[[ $(psql "$database_url" -Atqc 'SELECT count(*) FROM node_leftovers') == 0 ]]
}
no_trace() { # data directory of a daemon
	[[ -z $(find "$1" -path "*$server*" -print -quit) ]]
}
move_to() { # node; prints the job
	call 202 POST "/servers/$server/move" "{\"node_id\":\"$1\"}" | jq -r .job.id
}
on_node() { # node
	[[ $(psql "$database_url" -Atqc "SELECT node_id FROM servers WHERE id = '$server'") == "$1" ]]
}
# The server's backups with their hashes, each downloaded and compared.
stored_backups() {
	local id sha256
	get "$backups_path?limit=100" | jq -r '.items[] | "\(.id) \(.sha256)"' | sort >"$work/backups.txt"
	while read -r id sha256; do
		expect 'downloading a backup' 200 "$(request GET "$url/api/v1$backups_path/$id/content")"
		[[ $(hash_of "$work/reply") == "$sha256" ]] || die "backup $id is not what the panel has the hash of"
	done <"$work/backups.txt"
	cat "$work/backups.txt"
}
same_as_before() { # what
	manifest >"$work/moved"
	diff <(echo "$before_move") "$work/moved" >&2 || die "$1: the files are not the same"
	[[ -z $(find "$server_files" ! -uid "$server_uid") ]] || die "$1: files have another owner"
	[[ $(stored_backups) == "$backups_before" ]] || die "$1: the backups are not the same"
}

step 'a second node'
created=$(call 201 POST /admin/nodes '{"name":"e2e-second","public_address":"127.0.0.1"}')
second=$(jq -r .node.id <<<"$created")
# The same ports: the server runs on one of the two at a time.
call 201 POST "/admin/nodes/$second/allocations" \
	"{\"ip\":\"127.0.0.1\",\"ports\":\"$game_port-$((game_port + 1))\"}" >/dev/null
jq -r .enrollment.token <<<"$created" | "${second_env[@]}" AKAGANE_DATA_DIR="$work/second-node" \
	"$akagane" enroll --panel "$(jq -r .enrollment.panel_address <<<"$created")" --token-stdin
start_second() {
	"${second_env[@]}" AKAGANE_DATA_DIR="$work/second-node" "$akagane" run >>"$work/second.log" 2>&1 &
	second_pid=$!
	wait_for 'the second node to be online' 90 second_is online
}
start_second
ok 'online'

call 409 POST "/servers/$server/move" "{\"node_id\":\"$second\"}" >/dev/null
ok 'a running server is not moved'
power stop
wait_server offline 90
before_move=$(manifest)
backups_before=$(stored_backups)
[[ -n $backups_before ]] || die 'there is no backup on the node, so the move would prove less'

step 'a move that would lose a file'
python3 - "$server_files" <<-'PY'
	import os, sys
	os.chdir(sys.argv[1])
	# Longer in all than a path may be in an archive.
	for name in ["too-long"] + ["d" * 200] * 21:
	    os.mkdir(name)
	    os.chdir(name)
	open("precious", "w").close()
PY
own "$server_files/too-long"
job=$(move_to "$second")
[[ $(job_outcome "$job" 120) == failed ]] || die 'the move succeeded without one of the files'
get "/jobs/$job" | jq -r .error | grep -q 'its path is too long' ||
	die "the job does not say why: $(get "/jobs/$job" | jq -r .error)"
on_node "$node" || die 'the server changed nodes'
rm -rf "$server_files/too-long"
wait_for 'the leftovers of the refused move to go' 90 nothing_left_over
no_trace "$work/second-node" || die 'the second node has something of the server'
same_as_before 'after the refused move'
ok 'refused with the reason, and nothing changed'

step 'a move to a node that stops answering'
kill -STOP "$second_pid"
job=$(move_to "$second")
[[ $(job_outcome "$job" 240) == failed ]] || die 'the move succeeded without the new node'
echo "note: it failed with: $(get "/jobs/$job" | jq -r .error)"
on_node "$node" || die 'the server changed nodes'
same_as_before 'after the failed move'
power start
wait_server running "$start_time"
ok 'the server starts on its old node, with everything in place'
kill -CONT "$second_pid"
stop_process "$second_pid"
start_second
wait_for 'the leftovers of the failed move to go' 120 nothing_left_over
no_trace "$work/second-node" || die 'the second node has something of the server'
ok 'nothing is left on the other node once it is back'
power stop
wait_server offline 90
before_move=$(manifest)

step 'a move to the second node'
job_succeeds "$(move_to "$second")" 900
on_node "$second" || die 'the server is not on the second node'
server_files=$second_files
same_as_before 'after the move'
ok 'every file, mode, time, link and backup is the same'
wait_for 'the old node to delete its copy' 120 nothing_left_over
no_trace "$work/daemon" || die "the old node still has: $(find "$work/daemon" -path "*$server*" | head -5)"
ok 'nothing is left on the old node'
[[ $(get "/servers/$server/sftp" | jq -r .port) == "$((sftp_port + 1))" ]] ||
	die 'the SFTP details name the old node'
power start
wait_server running "$start_time"
[[ $(server_label=$run-b.server containers --filter status=running | wc -l) == 1 ]] ||
	die 'it does not run on the second node'
[[ -z $(containers --filter status=running) ]] || die 'it still runs on the old node'
send list 'players online'
ok 'it runs there, and the console answers'

step 'the move back'
power stop
wait_server offline 90
before_move=$(manifest)
job_succeeds "$(move_to "$node")" 900
server_files=$first_files
same_as_before 'after the move back'
wait_for 'the second node to delete its copy' 120 nothing_left_over
no_trace "$work/second-node" || die 'the second node still has something of the server'
power start
wait_server running "$start_time"
send list 'players online'
ok 'the same again, and the server runs where it began, console included'

stop_process "$second_pid"
second_pid=
