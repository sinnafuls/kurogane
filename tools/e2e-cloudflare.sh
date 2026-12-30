#!/usr/bin/env bash
# Friendly addresses against the real Cloudflare, through a panel that is running.
#
#   CLOUDFLARE_TOKEN=… CLOUDFLARE_ZONE=example.com \
#   PANEL_URL=http://127.0.0.1:8080 PANEL_API_KEY=… PANEL_SERVER=<server id> \
#     tools/e2e-cloudflare.sh
#
# The token needs DNS Edit and Zone Read on the zone, given by name or ID. The key is an admin's,
# with every permission and not limited to other servers.
#
# It makes and removes records only on names that begin with kg-e2e-, and compares every record
# of the zone before and after: nothing else may differ. So nobody else should edit the zone
# while it runs. A shared domain or a token that it added to the panel is removed again.
set -euo pipefail

: "${CLOUDFLARE_TOKEN:?}" "${CLOUDFLARE_ZONE:?}"
: "${PANEL_URL:?}" "${PANEL_API_KEY:?}" "${PANEL_SERVER:?}"
export CLOUDFLARE_TOKEN
for tool in curl jq; do
	command -v "$tool" >/dev/null || { echo "$tool is not installed" >&2; exit 2; }
done

die() {
	echo "FAILED: $*" >&2
	exit 1
}
ok() { echo "ok: $*"; }

work=$(mktemp -d)
run=kg-e2e-$(date +%s)
zone= shared= shared_made= credential= name_id= canary=

# Keys are read from a pipe, so that they are on no command line.
cf() { # method, path below the API, [body]
	curl -sS --fail-with-body -X "$1" "https://api.cloudflare.com/client/v4$2" \
		-H @<(printf 'Authorization: Bearer %s\n' "$CLOUDFLARE_TOKEN") \
		${3+-H 'Content-Type: application/json' --data "$3"}
}

# Sets `status` and `reply`. A body is read from standard input when the third argument is `-`.
panel() { # method, path, [body]
	status=$(curl -sS -o "$work/reply" -w '%{http_code}' -X "$1" "$PANEL_URL/api/v1$2" \
		-H @<(printf 'Authorization: Bearer %s\n' "$PANEL_API_KEY") \
		${3+-H 'Content-Type: application/json' --data-binary "$([[ $3 == - ]] && echo @- || echo "$3")"})
	reply=$(<"$work/reply")
}

expect() { # status, method, path, [body]
	local wanted=$1
	shift
	panel "$@"
	[[ $status == "$wanted" ]] || die "$1 $2 answered $status, not $wanted: $reply"
}

# Every record of the zone, one line each, by ID.
records() {
	local page=1 answer
	while :; do
		answer=$(cf GET "/zones/$zone/dns_records?per_page=100&page=$page") || return 1
		jq -cS '.result[] | {id, type, name, content, data, comment, proxied, ttl, modified_on}' <<<"$answer"
		((page < $(jq '.result_info.total_pages' <<<"$answer"))) || break
		page=$((page + 1))
	done | sort
}

# Waits until the zone holds what it held before, plus the canary.
until_as_before() {
	for _ in $(seq 60); do
		records >"$work/now"
		cmp -s "$work/before" "$work/now" && return 0
		sleep 2
	done
	diff "$work/before" "$work/now" >&2 || true
	return 1
}

cleanup() {
	local status_on_exit=$?
	set +e
	[[ -n $name_id ]] && panel DELETE "/servers/$PANEL_SERVER/domains/$name_id"
	[[ -n $canary ]] && cf DELETE "/zones/$zone/dns_records/$canary" >/dev/null
	# Both are refused until the names are gone from Cloudflare.
	if [[ -n $shared_made ]]; then
		for _ in $(seq 30); do
			panel DELETE "/admin/domains/$shared"
			[[ $status == 409 ]] || break
			sleep 2
		done
	fi
	[[ -n $credential ]] && panel DELETE "/admin/dns-credentials/$credential"
	rm -rf "$work"
	exit "$status_on_exit"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

zones=$(cf GET '/zones?per_page=50')
found=$(jq -r --arg z "$CLOUDFLARE_ZONE" '.result[] | select(.id == $z or .name == $z) | "\(.id) \(.name)"' <<<"$zones")
[[ -n $found ]] || die "the token does not see the zone $CLOUDFLARE_ZONE"
read -r zone domain <<<"$found"
records >"$work/start"
! grep -q '"name":"[^"]*kg-e2e-' "$work/start" || die 'the zone already has kg-e2e- records; remove them first'

expect 200 GET "/servers/$PANEL_SERVER"
minecraft=$(jq -r '.capabilities | index("minecraft-java") != null' <<<"$reply")

expect 201 POST /admin/dns-credentials - < <(jq -n --arg name "$run" '{name: $name, token: env.CLOUDFLARE_TOKEN}')
[[ $reply != *"$CLOUDFLARE_TOKEN"* ]] || die 'the panel sent the token back'
credential=$(jq -r .id <<<"$reply")
ok 'the panel took the token'

expect 200 GET /admin/domains
shared=$(jq -r --arg d "$domain" '.[] | select(.domain == $d and .enabled) | .id' <<<"$reply")
if [[ -z $shared ]]; then
	expect 201 POST /admin/domains "$(jq -n --arg c "$credential" --arg z "$zone" \
		'{credential_id: $c, zone_id: $z, per_server: 1}')"
	shared=$(jq -r .id <<<"$reply")
	shared_made=yes
fi

body() { # name, kind
	jq -nc --arg d "$shared" --arg n "$1" --arg k "$2" '{domain_id: $d, name: $n, kind: $k}'
}

# A record that the panel did not make.
canary=$(cf POST "/zones/$zone/dns_records" "$(jq -nc --arg n "$run-theirs.$domain" \
	'{type: "A", name: $n, content: "192.0.2.1", ttl: 60, proxied: false, comment: "kg-e2e"}')" | jq -r .result.id)
records >"$work/before"
expect 409 POST "/servers/$PANEL_SERVER/domains" "$(body "$run-theirs" address)"
until_as_before || die 'a name that was taken changed the zone'
ok 'a record of someone else is in the way, and stays as it is'

kinds=(address)
[[ $minecraft == true ]] && kinds+=(minecraft)
for kind in "${kinds[@]}"; do
	name=$run-$kind
	expect 201 POST "/servers/$PANEL_SERVER/domains" "$(body "$name" "$kind")"
	name_id=$(jq -r .id <<<"$reply")
	[[ $(jq -r .status <<<"$reply") == active ]] || die "the name is not active: $reply"
	records >"$work/now"
	# Nothing that was there is different.
	[[ -z $(comm -23 "$work/before" "$work/now") ]] || die 'another record was changed or removed'
	added=$(comm -13 "$work/before" "$work/now")
	wanted=1
	[[ $kind == minecraft ]] && wanted=2
	[[ $(jq -s length <<<"$added") == "$wanted" ]] || die "expected $wanted new records: $added"
	jq -se --arg host "$name.$domain" 'all(
		(.name == $host or .name == "_minecraft._tcp." + $host)
		and (.comment | startswith("kurogane:")) and .ttl == 60)' <<<"$added" >/dev/null ||
		die "a new record is not as it should be: $added"
	ok "$kind: made $wanted record(s) and changed nothing else"

	expect 204 DELETE "/servers/$PANEL_SERVER/domains/$name_id"
	name_id=
	until_as_before || die 'removing the name did not leave the zone as it was'
	ok "$kind: removed"
done
[[ $minecraft == true ]] || echo 'skipped: the server is not Minecraft Java, so no SRV record was tried'

cf DELETE "/zones/$zone/dns_records/$canary" >/dev/null
canary=
records >"$work/end"
cmp -s "$work/start" "$work/end" || die "the zone is not as it was: $(diff "$work/start" "$work/end")"
ok 'the zone is as it was'
