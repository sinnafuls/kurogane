# shellcheck shell=bash
# Milestone 3 for real: files over HTTP and SFTP. Sourced by tools/e2e-node.sh once the server
# is running, and uses its helpers and variables.

if [[ $mode == fast ]]; then
	transfer_bytes=$((16 * 1024 * 1024))
	archive_bytes=$((384 * 1024 * 1024))
else
	transfer_bytes=$((5 * 1024 * 1024 * 1024))
	archive_bytes=$((2 * 1024 * 1024 * 1024))
fi
# Far below the size of what is moved in a full run, far above what streaming needs.
memory_growth_kib=$((256 * 1024))

files_url="$url/api/v1/servers/$server/files"
server_uid=${container_user%:*}

# ---- HTTP -------------------------------------------------------------------------------

request() { # method, URL, more arguments of curl; prints the status, leaves the body in reply
	local method=$1 target=$2
	shift 2
	: >"$work/reply"
	curl -sS -m 1800 -o "$work/reply" -w '%{http_code}' -X "$method" \
		-H "origin: $origin" -H "cookie: $cookie" "$@" "$target" || true
}
upload() { # local file, path; prints the status
	request PUT "$files_url/content?path=$2" -H 'content-type: application/octet-stream' -T "$1"
}
download() { # path; prints the status
	request GET "$files_url/content?path=$1"
}
change() { # action, JSON; prints the status
	request POST "$files_url/$1" -H 'content-type: application/json' --data-binary "$2"
}
expect() { # what, status pattern, status
	[[ $3 =~ ^($2)$ ]] || die "$1: expected $2, got $3: $(head -c 500 "$work/reply")"
}
no_canary() { # what, file
	! grep -qaF "$canary" "$2" || die "$1 gave away the file outside the server"
}
job_outcome() { # job, seconds; prints succeeded or failed
	local deadline=$((SECONDS + $2)) status
	while :; do
		status=$(get "/jobs/$1" | jq -r .status)
		[[ $status != succeeded && $status != failed ]] || break
		((SECONDS < deadline)) || die "the job is still $status after $2 s"
		sleep 0.5
	done
	echo "$status"
}
started_job() { # action, JSON; prints the job ID
	local status
	status=$(change "$1" "$2")
	expect "$1" 202 "$status"
	jq -r .job.id "$work/reply"
}
hash_of() { sha256sum "$1" | cut -d' ' -f1; }
own() { chown -Rh "$container_user" "$@"; }
centiseconds() { awk '{printf "%d\n", $1 * 100}' /proc/uptime; }

# ---- SFTP -------------------------------------------------------------------------------

details=$(get "/servers/$server/sftp")
[[ $(jq -r .host <<<"$details") == 127.0.0.1 && $(jq -r .port <<<"$details") == "$sftp_port" ]] ||
	die "the SFTP details do not say where the node listens: $details"
admin_user=$(jq -r .username <<<"$details")
[[ $admin_user == "e2e-admin.$(tr -d - <<<"$server" | tail -c 13)" ]] ||
	die "unexpected SFTP username $admin_user"
ssh-keyscan -p "$sftp_port" 127.0.0.1 >"$work/known_hosts" 2>/dev/null || die 'no SSH host key'
ssh-keygen -lf "$work/known_hosts" | grep -qF "$(jq -r .host_key_fingerprint <<<"$details")" ||
	die 'the host key is not the one the panel shows'
admin_secret=$(call 201 POST "/servers/$server/sftp/password" | jq -r .password)
[[ $admin_secret =~ ^[A-Za-z0-9]{32}$ ]] || die 'the SFTP password is not 32 letters and digits'

printf '#!/bin/sh\nprintf "%%s\\n" "$E2E_SFTP_PASSWORD"\n' >"$work/askpass"
chmod 700 "$work/askpass"
# BatchMode comes before sftp's own -b turns it on, and the first one counts.
sftp_options=(-F /dev/null -P "$sftp_port" -o BatchMode=no -o StrictHostKeyChecking=yes
	-o UserKnownHostsFile="$work/known_hosts" -o GlobalKnownHostsFile=/dev/null
	-o PubkeyAuthentication=no -o PreferredAuthentications=password
	-o NumberOfPasswordPrompts=1 -o ConnectTimeout=10)

# One connection, one batch. Fails when signing in or any command fails.
sftp_as() { # user, password, commands
	local user=$1 secret=$2
	shift 2
	printf '%s\n' "$@" |
		E2E_SFTP_PASSWORD=$secret SSH_ASKPASS=$work/askpass SSH_ASKPASS_REQUIRE=force \
			timeout 1800 sftp "${sftp_options[@]}" -b - "$user@127.0.0.1" >"$work/sftp.out" 2>&1
}
admin_sftp() { sftp_as "$admin_user" "$admin_secret" "$@"; }
may() { # what, user, password, command
	sftp_as "$2" "$3" "$4" || die "$1: '$4' failed: $(cat "$work/sftp.out")"
}
may_not() { # what, user, password, command
	# Signing in has to work, or the refusal says nothing about the command.
	sftp_as "$2" "$3" pwd || die "$1: could not sign in: $(cat "$work/sftp.out")"
	! sftp_as "$2" "$3" "$4" || die "$1: '$4' was allowed: $(cat "$work/sftp.out")"
}

# A session that stays open. Commands go in through descriptor 7.
open_session() { # user, password, more options of sftp
	local user=$1 secret=$2
	shift 2
	rm -f "$work/session.in" "$work/session.out"
	mkfifo "$work/session.in"
	E2E_SFTP_PASSWORD=$secret SSH_ASKPASS=$work/askpass SSH_ASKPASS_REQUIRE=force \
		sftp "${sftp_options[@]}" "$@" "$user@127.0.0.1" <"$work/session.in" >"$work/session.out" 2>&1 &
	sftp_pid=$!
	exec 7>"$work/session.in"
	echo 'ls /' >&7
	wait_for 'the SFTP session' 20 grep -q plain "$work/session.out"
}
session_alive() { kill -0 "$sftp_pid" 2>/dev/null; }
# Prints how long the session lasted from now, failing after the limit.
session_ends() { # what, seconds
	local from waited
	from=$(centiseconds)
	while session_alive; do
		waited=$(($(centiseconds) - from))
		((waited <= $2 * 100)) || die "$1: the session is still open after $2 s"
		echo 'ls /' >&7 2>/dev/null || true
		sleep 0.2
	done
	exec 7>&-
	wait "$sftp_pid" 2>/dev/null || true
	sftp_pid=
	waited=$(($(centiseconds) - from))
	((waited <= $2 * 100)) || die "$1: the session ended after $((waited / 100)) s"
	ok "$1 (after $((waited / 100)) s)"
}

# ---- memory -----------------------------------------------------------------------------

memory_of() { awk -v key="$2:" '$1 == key { print $2 }' "/proc/$1/status"; } # pid, field
memory_start() {
	echo 5 >"/proc/$panel_pid/clear_refs"
	echo 5 >"/proc/$daemon_pid/clear_refs"
	panel_before=$(memory_of "$panel_pid" VmRSS)
	daemon_before=$(memory_of "$daemon_pid" VmRSS)
}
memory_end() { # what
	local panel_peak daemon_peak
	panel_peak=$(memory_of "$panel_pid" VmHWM)
	daemon_peak=$(memory_of "$daemon_pid" VmHWM)
	echo "memory: $1: panel $panel_before -> $panel_peak KiB peak, daemon $daemon_before -> $daemon_peak KiB peak" |
		tee -a "$work/memory.txt"
	((panel_peak - panel_before < memory_growth_kib)) || die "the panel's memory grew with the file"
	((daemon_peak - daemon_before < memory_growth_kib)) || die "the daemon's memory grew with the file"
}

step "files of $transfer_bytes bytes over HTTP"
head -c "$transfer_bytes" /dev/urandom >"$work/source"
source_hash=$(hash_of "$work/source")
memory_start
expect 'upload' 204 "$(upload "$work/source" /transfer/http.bin)"
memory_end 'HTTP upload'
[[ $(hash_of "$server_files/transfer/http.bin") == "$source_hash" ]] || die 'the node holds other bytes'
[[ $(stat -c %u "$server_files/transfer/http.bin") == "$server_uid" ]] ||
	die "the game server does not own the uploaded file"
memory_start
downloaded=$(curl -sSf -m 1800 -H "cookie: $cookie" "$files_url/content?path=/transfer/http.bin" |
	sha256sum | cut -d' ' -f1)
memory_end 'HTTP download'
[[ $downloaded == "$source_hash" ]] || die 'the download has other bytes'
expect 'delete' 204 "$(change delete '{"paths":["/transfer/http.bin"]}')"
ok 'uploaded and downloaded with the same SHA-256'

step "files of $transfer_bytes bytes over SFTP"
memory_start
admin_sftp "put $work/source /transfer/sftp.bin" || die "SFTP upload: $(cat "$work/sftp.out")"
memory_end 'SFTP upload'
[[ $(hash_of "$server_files/transfer/sftp.bin") == "$source_hash" ]] || die 'the node holds other bytes'
[[ $(stat -c %u "$server_files/transfer/sftp.bin") == "$server_uid" ]] ||
	die "the game server does not own the uploaded file"
rm "$work/source"
memory_start
admin_sftp "get /transfer/sftp.bin $work/back" || die "SFTP download: $(cat "$work/sftp.out")"
memory_end 'SFTP download'
[[ $(hash_of "$work/back") == "$source_hash" ]] || die 'the download has other bytes'
rm "$work/back"
admin_sftp 'rm /transfer/sftp.bin' || die "SFTP rm: $(cat "$work/sftp.out")"
ok 'uploaded and downloaded with the same SHA-256'

# ---- escapes ----------------------------------------------------------------------------

step 'a file outside the server'
canary="canary-$(head -c 12 /dev/urandom | sha256sum | cut -c1-24)"
canary_dir=$(dirname "$server_files")/e2e-canary
mkdir "$canary_dir"
echo "$canary" >"$canary_dir/secret"
outside() {
	(cd "$canary_dir" && find . -printf '%p %y %m %U %G %s %n %l\n' | sort &&
		find . -type f -exec sha256sum {} + | sort)
}
outside_before=$(outside)
untouched() { # what
	[[ $(outside) == "$outside_before" ]] || die "$1 changed what is outside the server: $(outside)"
}

mkdir -p "$server_files/in/sub" "$server_files/pack"
echo inside >"$server_files/in/secret"
echo plain >"$server_files/plain"
echo packed >"$server_files/pack/ok.txt"
ln -s "$canary_dir" "$server_files/out-abs"
ln -s ../e2e-canary "$server_files/out-rel"
ln -s "$canary_dir/secret" "$server_files/out-file"
ln -s out-rel "$server_files/chain"
ln -s /etc "$server_files/etc-link"
ln -s loop "$server_files/loop"
ln -s in "$server_files/in-link"
ln -s "$canary_dir" "$server_files/pack/out"
ln -s "$canary_dir/secret" "$server_files/pack/out-file"
own "$server_files/in" "$server_files/pack" "$server_files/plain" "$server_files"/out-* \
	"$server_files/chain" "$server_files/etc-link" "$server_files/loop" "$server_files/in-link"
echo planted >"$work/planted"

step 'a directory whose parent is missing'
expect 'mkdir without a parent' 404 "$(change directories '{"path":"/no-such/child"}')"
[[ ! -e $server_files/no-such ]] || die 'the parent was made'
ok 'refused'

step 'escapes over HTTP'
for path in /.. /../e2e-canary/secret /in/../../e2e-canary/secret '/%2e%2e/e2e-canary/secret' \
	'/in/%2E%2E/%2E%2E/e2e-canary/secret' e2e-canary/secret; do
	expect "download $path" 422 "$(download "$path")"
	no_canary "download $path" "$work/reply"
	expect "upload $path" 422 "$(upload "$work/planted" "$path")"
done
for path in /out-file /out-abs/secret /out-rel/secret /chain/secret /etc-link/passwd; do
	expect "download $path" 404 "$(download "$path")"
	no_canary "download $path" "$work/reply"
done
expect 'download a link loop' '404|409' "$(download /loop)"
for path in /out-abs /out-rel /chain /etc-link; do
	expect "list $path" 404 "$(request GET "$files_url?path=$path")"
	no_canary "list $path" "$work/reply"
done
expect 'list /' 200 "$(request GET "$files_url?path=/")"
jq -e '.entries | map(select(.name == "out-abs")) | .[0].kind == "symlink" and .[0].target_kind == null' \
	"$work/reply" >/dev/null || die 'a link that leads outside is not shown as leading nowhere'
for path in /out-abs/new /out-rel/new /chain/new /out-file; do
	expect "upload $path" 404 "$(upload "$work/planted" "$path")"
	untouched "upload $path"
done
expect 'mkdir through a link' 404 "$(change directories '{"path":"/out-abs/made"}')"
expect 'rename out of outside' 404 "$(change rename '{"from":"/out-rel/secret","to":"/stolen"}')"
expect 'rename into outside' 404 "$(change rename '{"from":"/plain","to":"/out-abs/plain"}')"
# Something missing is no error to delete, so either answer is right. Nothing may go.
expect 'delete through a link' '204|404' "$(change delete '{"paths":["/out-abs/secret","/chain/secret"]}')"
expect 'extract through a link' '404|409|422' \
	"$(change extract '{"path":"/out-abs/secret.zip","destination":"/"}')"
untouched 'the changes through links'
[[ -e $server_files/plain && ! -e $server_files/stolen ]] || die 'a refused rename moved something'

status=$(change compress '{"paths":["/out-abs/secret"],"destination":"/stolen.zip"}')
expect 'compress through a link' '202|404' "$status"
if [[ $status == 202 ]]; then
	[[ $(job_outcome "$(jq -r .job.id "$work/reply")" 60) == failed ]] ||
		die 'compressing through a link that leads outside succeeded'
fi
[[ $(job_outcome "$(started_job compress '{"paths":["/pack"],"destination":"/pack.zip"}')" 60) == succeeded ]] ||
	die 'a directory with links could not be compressed'
python3 - "$server_files/pack.zip" "$canary" <<-'PY' || die 'the archive holds more than the directory'
	import sys, zipfile
	with zipfile.ZipFile(sys.argv[1]) as archive:
	    names = [name.rstrip("/") for name in archive.namelist()]
	    assert "pack/ok.txt" in names, names
	    assert not any(name.startswith("pack/out") for name in names), names
	    assert all(sys.argv[2].encode() not in archive.read(name) for name in archive.namelist())
PY
ok 'links that lead outside are refused and left out of archives'

step 'nothing is moved or packed into itself through a link'
expect 'move into itself' 422 "$(change rename '{"from":"/in","to":"/in-link/sub/in"}')"
[[ $(jq -r '.errors[].field' "$work/reply") == to ]] || die "the wrong field: $(cat "$work/reply")"
expect 'pack into itself' 422 "$(change compress '{"paths":["/in"],"destination":"/in-link/in.zip"}')"
[[ $(jq -r '.errors[].field' "$work/reply") == destination ]] || die "the wrong field: $(cat "$work/reply")"
[[ -f $server_files/in/secret && ! -e $server_files/in/in.zip ]] || die 'the refused change happened'
ok 'refused'

step 'archives with entries that escape'
mkdir "$work/archives"
python3 - "$work/archives" "$canary_dir" "$mode" <<-'PY'
	import io, stat, sys, tarfile, zipfile
	out, canary, mode = sys.argv[1:]
	PLANTED = b"planted\n"

	def zip_(name, entries):
	    with zipfile.ZipFile(f"{out}/{name}", "w") as archive:
	        for path, target in entries:
	            info = zipfile.ZipInfo(path)
	            if target is None:
	                archive.writestr(info, PLANTED)
	            else:
	                info.create_system = 3
	                info.external_attr = (stat.S_IFLNK | 0o777) << 16
	                archive.writestr(info, target)

	def tar(name, entries):
	    with tarfile.open(f"{out}/{name}", "w:gz" if name.endswith("gz") else "w") as archive:
	        for path, kind, target in entries:
	            info = tarfile.TarInfo(path)
	            info.type = kind
	            info.linkname = target
	            if kind == tarfile.REGTYPE:
	                info.size = len(PLANTED)
	                archive.addfile(info, io.BytesIO(PLANTED))
	            else:
	                archive.addfile(info)

	for label, path in [("up", "../../e2e-canary/planted"), ("near", "../escaped"),
	                    ("abs", f"{canary}/planted")]:
	    zip_(f"fail-{label}.zip", [("ok", None), (path, None)])
	    for suffix in ["tar", "tar.gz"]:
	        tar(f"fail-{label}.{suffix}", [("ok", tarfile.REGTYPE, ""), (path, tarfile.REGTYPE, "")])
	zip_("any-link.zip", [("l", canary), ("l/planted", None), ("f", f"{canary}/secret"), ("f", None)])
	tar("any-link.tar", [("l", tarfile.SYMTYPE, canary), ("l/planted", tarfile.REGTYPE, ""),
	                     ("r", tarfile.SYMTYPE, "../../e2e-canary"), ("r/planted", tarfile.REGTYPE, ""),
	                     ("f", tarfile.SYMTYPE, f"{canary}/secret"), ("f", tarfile.REGTYPE, "")])
	tar("any-hardlink.tar", [("h", tarfile.LNKTYPE, f"{canary}/secret"), ("h", tarfile.REGTYPE, ""),
	                         ("i", tarfile.LNKTYPE, "../../e2e-canary/secret")])
	tar("any-special.tar", [("p", tarfile.FIFOTYPE, ""), ("c", tarfile.CHRTYPE, "")])
	# The destination already holds a link that leads outside.
	zip_("any-through.zip", [("out/planted", None), ("out/secret", None)])

	tar("fail-many.tar", [(f"d/{n}", tarfile.DIRTYPE, "") for n in range(100_001)])
	if mode == "fast":
	    # Twice the disk limit of the server, from a few megabytes.
	    class Zeros:
	        def read(self, length):
	            return bytes(length)
	    with tarfile.open(f"{out}/fail-bomb.tar.gz", "w:gz", compresslevel=1) as archive:
	        info = tarfile.TarInfo("zeros")
	        info.size = 2 << 30
	        archive.addfile(info, Zeros())
PY
for archive in "$work/archives"/*; do
	name=$(basename "$archive")
	suffix=${name#*.}
	destination=$server_files/ex
	mkdir "$destination"
	[[ $name != any-through.zip ]] || ln -s "$canary_dir" "$destination/out"
	own "$destination"
	expect "upload $name" 204 "$(upload "$archive" "/evil.$suffix")"
	job=$(started_job extract "{\"path\":\"/evil.$suffix\",\"destination\":\"/ex\"}")
	outcome=$(job_outcome "$job" 600)
	[[ $name != fail-* || $outcome == failed ]] || die "$name: the job $outcome"
	untouched "extracting $name"
	[[ ! -e $server_files/escaped ]] || die "$name wrote outside its destination"
	# The link that was there before is the only one there may be.
	odd=$(find "$destination" \( -type l -o -type p -o -type c -o -type b \) ! -path "$destination/out")
	[[ -z $odd ]] || die "$name made links or special files: $odd"
	! grep -rqaF "$canary" "$destination" || die "$name copied the file outside the server"
	rm -rf "$destination" "${server_files:?}/evil.$suffix"
	ok "$name: $outcome"
done

step 'sizes over the disk limit'
mkdir "$server_files/sparse"
truncate -s $((disk + 1)) "$server_files/sparse/hole"
own "$server_files/sparse"
status=$(change compress '{"paths":["/sparse"],"destination":"/sparse.zip"}')
expect 'compress more than the disk limit' '202|507' "$status"
if [[ $status == 202 ]]; then
	[[ $(job_outcome "$(jq -r .job.id "$work/reply")" 120) == failed ]] ||
		die 'files that add up to more than the disk limit were packed'
fi
rm -rf "$server_files/sparse" "$server_files/sparse.zip"
ok 'refused'

if [[ $mode == fast ]]; then
	step 'archives that unpack to more than they seem to hold'
	mkdir "$work/bombs"
	truncate -s 8G "$work/bombs/hole"
	tar --sparse --format=gnu -C "$work/bombs" -czf "$work/bombs/sparse.tar.gz" hole
	rm "$work/bombs/hole"
	python3 - "$work/bombs" <<-'PY'
		import sys, tarfile, zipfile
		out = sys.argv[1]
		PART = 32 << 20  # 64 of these are twice the disk limit of the server.

		class Zeros:
		    def read(self, length):
		        return bytes(length)

		with zipfile.ZipFile(f"{out}/listed-again.zip", "w", zipfile.ZIP_DEFLATED) as archive:
		    archive.writestr("same", bytes(PART))
		    # The central directory names the one entry 64 times.
		    archive.filelist.extend(archive.filelist * 63)

		with tarfile.open(f"{out}/repeated.tar.gz", "w:gz", compresslevel=1) as archive:
		    for _ in range(64):
		        info = tarfile.TarInfo("same")
		        info.size = PART
		        archive.addfile(info, Zeros())
	PY
	for archive in "$work/bombs"/*; do
		name=$(basename "$archive")
		suffix=${name#*.}
		mkdir "$server_files/ex"
		own "$server_files/ex"
		expect "upload $name" 204 "$(upload "$archive" "/bomb.$suffix")"
		from=$(centiseconds)
		job=$(started_job extract "{\"path\":\"/bomb.$suffix\",\"destination\":\"/ex\"}")
		[[ $(job_outcome "$job" 60) == failed ]] || die "$name was unpacked"
		took=$((($(centiseconds) - from) / 100))
		held=$(du -sb "$server_files/ex" | cut -f1)
		((held <= disk)) || die "$name left $held bytes, more than the disk limit"
		rm -rf "$server_files/ex" "${server_files:?}/bomb.$suffix"
		ok "$name failed after $took s: $(get "/jobs/$job" | jq -r .error)"
	done
fi

step 'links swapped during operations'
mkdir "$server_files/swap-in"
echo inside >"$server_files/swap-in/secret"
own "$server_files/swap-in"
python3 - "$server_files" <<-'PY' &
	import os, sys
	os.chdir(sys.argv[1])
	while True:
	    for target in ["swap-in", "../e2e-canary"]:
	        os.symlink(target, "swap.new")
	        os.replace("swap.new", "swap")
PY
swapper_pid=$!
wait_for 'the link' 10 test -L "$server_files/swap"
for _ in $(seq 200); do
	expect 'download during swaps' '200|404|409|503' "$(download /swap/secret)"
	no_canary 'a download during swaps' "$work/reply"
	upload "$work/planted" /swap/planted >/dev/null
	change delete '{"paths":["/swap/planted"]}' >/dev/null
done
for _ in $(seq 20); do
	admin_sftp '-get /swap/secret '"$work/swapped" '-put '"$work/planted"' /swap/secret' || true
	[[ ! -e $work/swapped ]] || no_canary 'an SFTP download during swaps' "$work/swapped"
	rm -f "$work/swapped"
done
stop_process "$swapper_pid"
swapper_pid=
untouched 'swapping links'
rm -rf "$server_files/swap" "$server_files/swap.new" "$server_files/swap-in"
ok 'nothing outside was read or written'

step 'escapes over SFTP'
# Controls: ordinary files and links that stay inside work.
may 'a plain file' "$admin_user" "$admin_secret" "get /plain $work/got"
may 'a link inside' "$admin_user" "$admin_secret" "get /in-link/secret $work/got"
for path in /out-file /out-abs/secret /out-rel/secret /chain/secret /etc-link/passwd \
	/../e2e-canary/secret /in/../../e2e-canary/secret ../e2e-canary/secret "$canary_dir/secret" /loop; do
	rm -f "$work/got"
	may_not "get $path" "$admin_user" "$admin_secret" "get $path $work/got"
	[[ ! -e $work/got ]] || no_canary "SFTP get $path" "$work/got"
done
for command in "put $work/planted /out-abs/new" "put $work/planted /out-rel/new" \
	"put $work/planted /out-file" "put $work/planted /../e2e-canary/new" \
	'mkdir /out-abs/made' 'mkdir /../e2e-canary/made' 'rm /out-abs/secret' 'rm /chain/secret' \
	'rename /out-rel/secret /stolen' 'rename /plain /out-abs/plain' 'chmod 777 /out-file' \
	'ls /..' 'ln -s /etc/passwd /made-link' 'ln /plain /made-hardlink'; do
	may_not "$command" "$admin_user" "$admin_secret" "$command"
	untouched "SFTP $command"
done
# sftp prints the name of a link it cannot list through, and succeeds. Nothing behind it may show.
for path in /out-abs /out-rel /chain /etc-link; do
	for command in "ls $path" "ls -l $path/" "ls -l $path/*"; do
		admin_sftp "-$command" || true
		! grep -vF 'sftp> ' "$work/sftp.out" | grep -qE 'secret|passwd' ||
			die "SFTP $command listed what is outside: $(cat "$work/sftp.out")"
	done
done
[[ ! -e $server_files/made-link && ! -e $server_files/made-hardlink ]] || die 'a link was made over SFTP'
# Refused or ignored: either way nothing may change.
admin_sftp '-chown 0 /plain' '-chgrp 0 /plain' || true
[[ $(stat -c %u:%g "$server_files/plain") == "$container_user" ]] || die 'the owner changed'
admin_sftp '-chmod 7755 /plain' || true
[[ $((0$(stat -c %a "$server_files/plain") & 07000)) == 0 ]] || die 'a set-ID bit was set over SFTP'
# Removing and renaming act on a link itself.
may 'rename a link' "$admin_user" "$admin_secret" 'rename /out-file /renamed-link'
[[ -L $server_files/renamed-link ]] || die 'the rename did not move the link itself'
may 'remove a link' "$admin_user" "$admin_secret" 'rm /renamed-link'
expect 'delete links' 204 "$(change delete '{"paths":["/out-abs","/out-rel","/chain","/etc-link","/loop"]}')"
[[ ! -L $server_files/out-abs ]] || die 'the link was not deleted'
untouched 'removing links'
ok 'no way out over SFTP'

# ---- permissions and suspension ---------------------------------------------------------

step 'SFTP permissions'
member_password=$(head -c 18 /dev/urandom | base64)
printf '%s\n' "$member_password" | DATABASE_URL=$database_url "$kurogane" admin create \
	--username e2e-member --email e2e-member@example.test --password-stdin >/dev/null
psql "$database_url" -v ON_ERROR_STOP=1 -qc "UPDATE users SET is_admin = false WHERE username = 'e2e-member'"
member_cookie=$(sign_in e2e-member "$member_password")
grant() { # permissions, comma separated
	psql "$database_url" -v ON_ERROR_STOP=1 -q <<-SQL
		INSERT INTO server_members (server_id, user_id, permissions)
		SELECT '$server', id, '{$1}' FROM users WHERE username = 'e2e-member'
		ON CONFLICT (server_id, user_id) DO UPDATE SET permissions = EXCLUDED.permissions;
	SQL
}
new_member_secret() {
	member_secret=$(cookie=$member_cookie call 201 POST "/servers/$server/sftp/password" | jq -r .password)
}
grant files.sftp
member_user=$(cookie=$member_cookie get "/servers/$server/sftp" | jq -r .username)
new_member_secret

! sftp_as "$member_user" "$member_password" pwd || die 'the account password works over SFTP'
ok 'the account password is refused'
for command in 'ls /' "get /plain $work/got" "put $work/planted /member" 'rm /plain' 'mkdir /member-dir'; do
	may_not "only files.sftp: $command" "$member_user" "$member_secret" "$command"
done
grant files.sftp,files.read
may 'files.read' "$member_user" "$member_secret" 'ls /in'
may 'files.read' "$member_user" "$member_secret" "get /plain $work/got"
for command in "put $work/planted /member" "put $work/planted /plain" 'rm /plain' 'mkdir /member-dir' \
	'rename /plain /moved' 'rmdir /in/sub' 'chmod 777 /plain'; do
	may_not "files.read only: $command" "$member_user" "$member_secret" "$command"
done
grant files.sftp,files.write
may 'files.write' "$member_user" "$member_secret" "put $work/planted /member"
may 'files.write' "$member_user" "$member_secret" 'rm /member'
may_not 'files.write without files.read' "$member_user" "$member_secret" "get /plain $work/got"
may_not 'files.write without files.read' "$member_user" "$member_secret" 'ls /in'
[[ $(cat "$server_files/plain") == plain ]] || die 'a refused command changed the file'
grant files.read,files.write
! sftp_as "$member_user" "$member_secret" pwd || die 'signed in without files.sftp'
ok 'SFTP follows files.sftp, files.read and files.write'

step 'open sessions'
grant files.sftp,files.read,files.write
open_session "$member_user" "$member_secret"
grant files.sftp
revoked_at=$(centiseconds)
refused_now() {
	rm -f "$work/got"
	echo "get /plain $work/got" >&7
	sleep 0.5
	[[ ! -e $work/got ]]
}
until refused_now; do
	(($(centiseconds) - revoked_at < 1000)) || die 'a permission taken away still works after 10 s'
done
session_alive || die 'the session ended although files.sftp remains'
ok 'a permission taken away applies to the open session'
grant files.read,files.write
session_ends 'losing files.sftp ends the session' 10

grant files.sftp,files.read,files.write
open_session "$member_user" "$member_secret"
old_secret=$member_secret
new_member_secret
session_ends 'a new password ends the session' 10
! sftp_as "$member_user" "$old_secret" pwd || die 'the replaced password still works'

choose_password() { # expected status, password
	cookie=$member_cookie call "$1" PUT "/servers/$server/sftp/password" \
		"$(jq -nc --arg password "$2" '{$password}')"
}
open_session "$member_user" "$member_secret"
old_secret=$member_secret
member_secret=' my "own" pass\word '
choose_password 204 "$member_secret" >/dev/null
session_ends 'a chosen password ends the session' 10
! sftp_as "$member_user" "$old_secret" pwd || die 'the password from before the chosen one still works'
! sftp_as "$member_user" 'my "own" pass\word' pwd || die 'the chosen password works without its spaces'
may 'a chosen password' "$member_user" "$member_secret" 'ls /in'
choose_password 422 "$member_password" | jq -e '.errors[0].field == "password"' >/dev/null ||
	die 'the account password can be chosen for SFTP'
may 'after a refused choice' "$member_user" "$member_secret" 'ls /in'
ok 'a chosen password works as typed, and cannot be the one of the account'

open_session "$member_user" "$member_secret"
cookie=$member_cookie call 204 DELETE "/servers/$server/sftp/password" >/dev/null
session_ends 'a deleted password ends the session' 10
! sftp_as "$member_user" "$member_secret" pwd || die 'the deleted password still works'
new_member_secret

# A download that is under way when the server is suspended.
head -c $((64 * 1024 * 1024)) /dev/urandom >"$server_files/slow"
own "$server_files/slow"
# 8 Mbit/s: about a minute.
open_session "$member_user" "$member_secret" -l 8192
printf 'get /slow %s\n' "$work/slow" >&7
wait_for 'the download to begin' 20 test -s "$work/slow"
psql "$database_url" -v ON_ERROR_STOP=1 -qc "UPDATE servers SET suspended = true WHERE id = '$server'"
session_ends 'suspension ends an open session in the middle of a download' 10
(($(stat -c %s "$work/slow") < 64 * 1024 * 1024)) || die 'the download ran to its end'
! sftp_as "$member_user" "$member_secret" pwd || die 'a member signed in to a suspended server'
may 'an admin while suspended' "$admin_user" "$admin_secret" 'ls /in'
psql "$database_url" -v ON_ERROR_STOP=1 -qc "UPDATE servers SET suspended = false WHERE id = '$server'"
may 'after the suspension' "$member_user" "$member_secret" 'ls /in'
rm "$server_files/slow" "$work/slow"
ok 'suspension keeps out everyone but admins'

step 'the panel is away'
open_session "$member_user" "$member_secret"
stop_process "$panel_pid"
panel_pid=
sleep 20
session_alive || die 'the session ended before the panel had been away for 30 s'
! sftp_as "$member_user" "$member_secret" pwd || die 'signed in without the panel'
session_ends 'the session ends when the panel cannot be asked' 20
start_panel
wait_for 'the node to reconnect' 90 node_state_is online
may 'with the panel back' "$member_user" "$member_secret" 'ls /in'

# ---- removal ----------------------------------------------------------------------------

step 'removing a member'
grant files.sftp,files.read,console.read
open_session "$member_user" "$member_secret"
E2E_COOKIE=$member_cookie E2E_ORIGIN=$origin node tools/e2e-node/console.mjs \
	"ws://127.0.0.1:$http_port/api/v1/servers/$server/ws" --timeout 60 \
	>"$work/member.jsonl" 2>"$work/member.err" &
console_pid=$!
wait_for 'the console of the member' 20 test -s "$work/member.jsonl"
session_alive && kill -0 "$console_pid" || die 'the session or the console ended before the removal'
member_id=$(get "/servers/$server/members" | jq -r '.[] | select(.username == "e2e-member").user_id')
[[ -n $member_id ]] || die 'the member is not listed'
# Uptime only goes forward, whatever is done to the clock meanwhile.
removed_at=$(centiseconds)
call 204 DELETE "/servers/$server/members/$member_id" >/dev/null
sftp_ended=
console_ended=
while [[ -z $sftp_ended || -z $console_ended ]]; do
	[[ -n $sftp_ended ]] || session_alive || sftp_ended=$(($(centiseconds) - removed_at))
	[[ -n $console_ended ]] || kill -0 "$console_pid" 2>/dev/null ||
		console_ended=$(($(centiseconds) - removed_at))
	(($(centiseconds) - removed_at <= 500)) ||
		die "5 s after the removal: SFTP ${sftp_ended:-still open}, console ${console_ended:-still open}"
	echo 'ls /' >&7 2>/dev/null || true
	sleep 0.1
done
exec 7>&-
wait "$sftp_pid" 2>/dev/null || true
sftp_pid=
wait "$console_pid" 2>/dev/null || true
console_pid=
grep -q 'closed with 1008' "$work/member.err" ||
	die "the console ended for another reason: $(cat "$work/member.err")"
ok "removal ended the SFTP session after $((sftp_ended * 10)) ms and the console after $((console_ended * 10)) ms"
! sftp_as "$member_user" "$member_secret" pwd || die 'a removed member signed in over SFTP'
cookie=$member_cookie call 404 GET "/servers/$server" >/dev/null
ok 'and neither can be opened again'

# ---- interrupted work -------------------------------------------------------------------

# A game writes its own files while it runs, so without --fast only one directory is compared.
listing() {
	local root=$server_files
	[[ $mode == fast ]] || root=$server_files/cut
	(cd "$root" && find . | sort)
}

# The stored state still says running while a restarted daemon connects, so ask for a file.
files_answer() { [[ $(request GET "$files_url?path=/") == 200 ]]; }

step 'an upload that is cut off'
mkdir "$server_files/cut"
echo old >"$server_files/cut/keep"
own "$server_files/cut"
head -c $((64 * 1024 * 1024)) /dev/urandom >"$work/cut"
before_cut=$(listing)
for path in /cut/keep /cut/never; do
	timeout 4 curl -sS -o /dev/null --limit-rate 2M -X PUT -H "origin: $origin" -H "cookie: $cookie" \
		-H 'content-type: application/octet-stream' -T "$work/cut" "$files_url/content?path=$path" \
		2>/dev/null && die 'the upload was not cut off'
done
left_as_before() { [[ $(listing) == "$before_cut" && $(cat "$server_files/cut/keep") == old ]]; }
wait_for 'the cut uploads to leave nothing behind' 45 left_as_before
ok 'what was there before is still there, and nothing else'

step 'a daemon restart during transfers'
head -c $((256 * 1024 * 1024)) /dev/urandom >"$server_files/slow"
own "$server_files/slow"
before_cut=$(listing)
curl -sS -m 300 -o /dev/null -w '%{http_code}' --limit-rate 2M -X PUT -H "origin: $origin" \
	-H "cookie: $cookie" -H 'content-type: application/octet-stream' -T "$work/cut" \
	"$files_url/content?path=/cut/keep" >"$work/up.status" 2>/dev/null &
upload_pid=$!
curl -sSf -m 300 -o "$work/slow" --limit-rate 4M -H "cookie: $cookie" \
	"$files_url/content?path=/slow" 2>/dev/null &
download_pid=$!
wait_for 'the download to begin' 20 test -s "$work/slow"
sleep 2
kill -0 "$upload_pid" && kill -0 "$download_pid" || die 'a transfer ended before the restart'
stop_daemon
wait "$upload_pid" || true
! grep -q '^2' "$work/up.status" || die "the interrupted upload was answered $(cat "$work/up.status")"
! wait "$download_pid" || die 'the interrupted download looks complete'
start_daemon
wait_for 'the node to answer about files' 60 files_answer
wait_server running 60
wait_for 'no trace of the interrupted upload' 45 left_as_before
expect 'a download after the restart' 200 "$(download /cut/keep)"
[[ $(cat "$work/reply") == old ]] || die 'other content after the restart'
expect 'an upload after the restart' 204 "$(upload "$work/planted" /cut/keep)"
rm "$server_files/slow" "$work/slow" "$work/cut"
ok 'both transfers failed, nothing was left behind, and files work again'

step 'a daemon restart during an archive job'
mkdir "$server_files/big"
head -c "$archive_bytes" /dev/urandom >"$server_files/big/blob"
own "$server_files/big"
job=$(started_job compress '{"paths":["/big"],"destination":"/big.zip"}')
sleep 1
[[ $(get "/jobs/$job" | jq -r .status) =~ ^(pending|running)$ ]] ||
	die 'the archive was done before the daemon could be restarted, so this proves nothing'
stop_daemon
start_daemon
[[ $(job_outcome "$job" 90) == failed ]] || die 'the interrupted job did not fail'
[[ ! -e $server_files/big.zip ]] || echo "note: the interrupted job left $(stat -c %s "$server_files/big.zip") bytes in big.zip"
rm -f "$server_files/big.zip"
echo small >"$server_files/big/blob"
[[ $(job_outcome "$(started_job compress '{"paths":["/big"],"destination":"/big.zip"}')" 60) == succeeded ]] ||
	die 'no new archive job after the restart'
rm -rf "$server_files/big" "$server_files/big.zip"
ok 'the job failed and the next one works'

if [[ $mode == fast ]]; then
	step 'one server cannot take every SFTP connection'
	body=$(jq -c --argjson port $((game_port + 1)) '.name = "e2e-second" | .port = $port' <<<"$body")
	reply=$(call 202 POST /servers "$body")
	second=$(jq -r .server.id <<<"$reply")
	job_succeeds "$(jq -r .job.id <<<"$reply")" "$install_time"
	second_user=$(get "/servers/$second/sftp" | jq -r .username)
	second_secret=$(call 201 POST "/servers/$second/sftp/password" | jq -r .password)

	signed_in() { (($(grep -l 'Remote working directory' "$work"/held.*.out 2>/dev/null | wc -l) == $1)); }
	held_pids=()
	for i in $(seq 32); do
		# The input stays open, so the session does too.
		E2E_SFTP_PASSWORD=$admin_secret SSH_ASKPASS=$work/askpass SSH_ASKPASS_REQUIRE=force \
			sftp "${sftp_options[@]}" "$admin_user@127.0.0.1" < <(echo pwd && exec sleep 600) \
			>"$work/held.$i.out" 2>&1 &
		held_pids+=($!)
		# Fewer at a time than may be signing in from one address.
		((i % 8)) || wait_for "$i sessions" 60 signed_in "$i"
	done
	! sftp_as "$admin_user" "$admin_secret" pwd || die 'a 33rd connection to one server was accepted'
	may 'another server while one is full' "$second_user" "$second_secret" 'ls /'
	signed_in 32 || die 'a held session ended'
	for pid in "${held_pids[@]}"; do
		kill -0 "$pid" || die 'a held session ended'
		kill "$pid"
	done
	admin_again() { admin_sftp pwd; }
	wait_for 'the connections to be free again' 30 admin_again
	job_succeeds "$(call 202 DELETE "/servers/$second" '{"name":"e2e-second"}' | jq -r .job.id)" 120
	ok '32 connections to one server leave another reachable'
fi

# Links stay for the deletion of the server, which must not follow them.
ln -s "$canary_dir" "$server_files/last-link"
own "$server_files/last-link"
untouched 'the file tests'
cat "$work/memory.txt"
