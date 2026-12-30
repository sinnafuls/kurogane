#!/usr/bin/env bash
# Tries databases for servers against a real MariaDB and MySQL in Docker, which the other tests
# do without. DATABASE_URL names a PostgreSQL server for the panel, as for `cargo test`.
set -euo pipefail
cd "$(dirname "$0")/.."

: "${DATABASE_URL:?set DATABASE_URL to a throwaway PostgreSQL server}"
maria_image=mariadb:11.8@sha256:2b25eed044d8a905fc485627cd479a424b44561ae5f5a39b63cc3e89edbb20d8
mysql_image=mysql:8.4@sha256:40cbe63f35f4ebcf8261d4bf3eceabce8a7d0043fef38b36315206a0c91a60ea
maria=kurogane-check-maria-$$
mysql=kurogane-check-mysql-$$
trap 'docker rm -f "$maria" "$mysql" >/dev/null 2>&1 || true' EXIT
docker run -d --name "$maria" -e MARIADB_ROOT_PASSWORD=dev -p 127.0.0.1::3306 \
	--tmpfs /var/lib/mysql "$maria_image" >/dev/null
docker run -d --name "$mysql" -e MYSQL_ROOT_PASSWORD=dev -p 127.0.0.1::3306 \
	--tmpfs /var/lib/mysql "$mysql_image" >/dev/null

answers() { # container, client. Over TCP, which the server of the image's own setup does not offer.
	for _ in $(seq 90); do
		if docker exec "$1" "$2" -h127.0.0.1 -uroot -pdev -e 'select 1' >/dev/null 2>&1; then
			return 0
		fi
		sleep 1
	done
	docker logs --tail 40 "$1" >&2
	echo "$2 did not start" >&2
	return 1
}
answers "$maria" mariadb
answers "$mysql" mysql
KUROGANE_TEST_MARIADB="mysql://root:dev@$(docker port "$maria" 3306/tcp | head -1)" \
	KUROGANE_TEST_MYSQL="mysql://root:dev@$(docker port "$mysql" 3306/tcp | head -1)" \
	KUROGANE_TEST_MARIADB_DUMP="docker exec $maria mariadb-dump" \
	KUROGANE_TEST_MYSQL_DUMP="docker exec $mysql mysqldump" \
	cargo test -p kurogane --test api --locked -- --ignored mysql_
