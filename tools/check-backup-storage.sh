#!/usr/bin/env bash
# Tries the panel's storage client against a real S3-compatible server, Versity S3 Gateway, in
# Docker: uploads in parts through signed addresses, downloads, deletes and what is discarded.
set -euo pipefail
cd "$(dirname "$0")/.."

image=versity/versitygw@sha256:6c597c8e9f7aa4ea25ebc1c414349949d1b385a08eac84705e1ec2a876bb8158
name="kurogane-check-s3-$$"
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT
# The bucket is a directory of what the gateway serves.
docker run -d --name "$name" -p 127.0.0.1::7070 --entrypoint sh "$image" -c \
	'mkdir -p /tmp/s3/backups && exec versitygw --access check-key --secret check-secret posix /tmp/s3' \
	>/dev/null
address=$(docker port "$name" 7070/tcp | head -1)
for _ in $(seq 50); do
	if curl -s -o /dev/null "http://$address/"; then
		break
	fi
	sleep 0.2
done
KUROGANE_TEST_S3="http://$address" \
	cargo test -p kurogane --lib --locked -- --ignored --exact \
	backups::storage::tests::against_real_storage
