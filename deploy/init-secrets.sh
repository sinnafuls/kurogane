#!/usr/bin/env bash
# Runs before the database on every start. The password is created once; the files are
# written under another name first, so an interrupted start cannot leave half of one.
set -euo pipefail
umask 077

dir=/run/kurogane
password_file=$dir/postgres_password
# The panel image's user. sqlx and libpq ignore a pgpass file that others can read.
panel_user=10001:10001

if [[ ! -s $password_file ]]; then
	od -An -tx1 -N32 /dev/urandom | tr -d ' \n' >"$password_file.new"
	chown postgres:postgres "$password_file.new"
	mv "$password_file.new" "$password_file"
fi

printf '*:*:*:kurogane:%s\n' "$(<"$password_file")" >"$dir/pgpass.new"
chown "$panel_user" "$dir/pgpass.new"
mv -f "$dir/pgpass.new" "$dir/pgpass"

chmod 0755 "$dir"
