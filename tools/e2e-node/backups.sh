# shellcheck shell=bash
# Milestone 6 for real: a backup restores to identical files, on the node's disk and in storage.
# Sourced by tools/e2e-node.sh while the server runs, and uses its helpers and variables.

s3_image=versity/versitygw@sha256:6c597c8e9f7aa4ea25ebc1c414349949d1b385a08eac84705e1ec2a876bb8158
backups_path=/servers/$server/backups

# Every entry with its kind, mode, time in seconds, and hash or target.
manifest() {
	python3 - "$server_files" <<-'PY'
		import hashlib, os, stat, sys
		root = sys.argv[1]
		def line(path):
		    data = os.lstat(path)
		    name = os.path.relpath(path, root)
		    if stat.S_ISLNK(data.st_mode):
		        return f"{name!r} link {os.readlink(path)!r}"
		    what = "directory"
		    if stat.S_ISREG(data.st_mode):
		        with open(path, "rb") as file:
		            what = hashlib.file_digest(file, "sha256").hexdigest()
		    # A backup holds what is in the server's directory, so not when that itself changed.
		    time = "" if path == root else int(data.st_mtime)
		    return f"{name!r} {what} {stat.S_IMODE(data.st_mode):o} {time}"
		lines = [line(root)]
		for folder, folders, files in os.walk(root):
		    lines += [line(os.path.join(folder, name)) for name in folders + files]
		print("\n".join(sorted(lines)))
	PY
}

backup() { # name; sets backup_id once it is complete
	local reply
	reply=$(call 202 POST "$backups_path" "{\"name\":\"$1\"}")
	backup_id=$(jq -r .backup.id <<<"$reply")
	job_succeeds "$(jq -r .job.id <<<"$reply")" 300
}
field() { get "$backups_path?limit=100" | jq -r --arg id "$backup_id" ".items[] | select(.id == \$id) | $1"; }

comes_back() { # where
	backup "$1"
	[[ $(field .status) == complete ]] || die "the backup is $(field .status)"
	# Asked first: every call to the API replaces the reply that the download is kept in.
	local sha256 size
	sha256=$(field .sha256)
	size=$(field .size_bytes)
	expect 'downloading the backup' 200 "$(request GET "$url/api/v1$backups_path/$backup_id/content")"
	[[ $(hash_of "$work/reply") == "$sha256" ]] || die 'the download is not what the panel has the hash of'
	[[ $(stat -c %s "$work/reply") == "$size" ]] || die 'the download has another size'

	echo changed >"$server_files/kept/note"
	echo new >"$server_files/made-since"
	rm -rf "$server_files/kept/empty" "$server_files/kept/way" "$server_files/kept/blob"
	own "$server_files/made-since" "$server_files/kept"
	[[ $(manifest) != "$before_backup" ]] || die 'nothing was changed, so this proves nothing'
	job_succeeds "$(call 202 POST "$backups_path/$backup_id/restore" '{"name":"e2e"}' | jq -r .job.id)" 300
	manifest >"$work/restored"
	diff <(echo "$before_backup") "$work/restored" >&2 || die 'the files are not what was backed up'
	[[ -z $(find "$server_files" ! -uid "$server_uid") ]] || die 'restored files have another owner'
	untouched "restoring from $1"
	ok "$1: identical files, times, modes, links and empty directories, and nothing newer"
}

step 'backups'
mkdir -p "$server_files/kept/empty"
# More than one part of an upload, and random, so that it stays that large.
head -c $((80 * 1024 * 1024)) /dev/urandom >"$server_files/kept/blob"
echo first >"$server_files/kept/note"
chmod 640 "$server_files/kept/note"
ln -s note "$server_files/kept/way"
own "$server_files/kept"
touch -d '2021-03-04 05:06:07' "$server_files/kept/note" "$server_files/kept/empty"

backup 'while it runs'
call 409 POST "$backups_path/$backup_id/restore" '{"name":"e2e"}' >/dev/null
ok 'a running server can be backed up but not restored'
power stop
wait_server offline 90
before_backup=$(manifest)

comes_back "the node's disk"
stored=$work/daemon/backups/$server
[[ -f $stored/$backup_id.tar.gz ]] || die "no backup in $stored"

docker run -d --name "$run-s3" -p 127.0.0.1::7070 --entrypoint sh "$s3_image" -c \
	'mkdir -p /tmp/s3/backups && exec versitygw --access check-key --secret check-secret posix /tmp/s3' \
	>/dev/null
s3_address=$(docker port "$run-s3" 7070/tcp | head -1)
s3_answers() { curl -s -m 2 -o /dev/null "http://$s3_address/"; }
wait_for 'the storage' 30 s3_answers
storage=$(call 201 POST /admin/backup-storage "$(jq -nc --arg endpoint "http://$s3_address" \
	'{name: "s3", $endpoint, region: "us-east-1", bucket: "backups", prefix: "panel/", path_style: true,
	  access_key_id: "check-key", secret_access_key: "check-secret"}')" | jq -r .id)
call 200 PATCH "/servers/$server/backup-settings" "{\"storage_id\":\"$storage\"}" >/dev/null
comes_back 'S3 storage'
[[ $(field .storage.id) == "$storage" ]] || die 'it was not stored in the storage'
objects() { docker exec "$run-s3" find /tmp/s3/backups/panel -type f; }
[[ -n $(objects) ]] || die 'the storage holds nothing'
! grep -qE 'X-Amz-|check-secret' "$work/panel.log" "$work/daemon.log" ||
	die 'a signed address or the storage key is in a log'
ok 'no signed address or key in the logs'

call 204 DELETE "$backups_path/$backup_id" >/dev/null
no_objects() { [[ -z $(objects) ]]; }
wait_for 'the backup to leave the storage' 60 no_objects
ok 'a deleted backup leaves the storage'
call 200 PATCH "/servers/$server/backup-settings" '{"storage_id":null}' >/dev/null
# The panel forgets a backup only after the storage has, and until then the storage is in use.
storage_deleted() { [[ $(request DELETE "$url/api/v1/admin/backup-storage/$storage") == 204 ]]; }
wait_for 'the storage to be free to delete' 30 storage_deleted
# The two on the node's disk stay, for the deletion of the server to remove.
power start
wait_server running "$start_time"
ok 'the server starts on the restored files'
