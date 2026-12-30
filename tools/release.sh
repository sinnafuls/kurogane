#!/usr/bin/env bash
# What .github/workflows/release.yml does that can be tried without pushing a tag.
#
#   tools/release.sh version              the version in Cargo.toml
#   tools/release.sh notes VERSION        its section of CHANGELOG.md
#   tools/release.sh compose IMAGE        the compose file that runs IMAGE without a checkout
#   tools/release.sh assets DIR IMAGE     completes DIR, which holds the binaries, as the files of
#                                         a release
#
#   tools/release.sh migrations REF       refuses a migration of REF that has changed since
#
# These ask GitHub with `gh`, about the repository in GITHUB_REPOSITORY:
#
#   tools/release.sh check                refuses what may not be released
#   tools/release.sh previous             what an upgrade is tested from
#   tools/release.sh newest VERSION       succeeds if no stable release is newer
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
repository=${GITHUB_REPOSITORY:-sinnafuls/kurogane}
# What the first release is upgraded from: the last commit before migration 0014. Not a later one:
# 0014 was edited after 64b374b, and a database that ran it in between cannot be migrated.
first=3fb7c3e

die() {
	echo "release: $*" >&2
	exit 1
}

version() {
	local found
	found=$(sed -n '/^\[workspace\.package\]/,/^\[workspace\.dependencies\]/s/^version = "\(.*\)"\r\?$/\1/p' \
		"$root/Cargo.toml")
	# No build metadata: an image tag cannot hold a `+`.
	[[ $found =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z]+(\.[0-9A-Za-z]+)*)?$ ]] ||
		die "Cargo.toml has no version that can be released: '$found'"
	echo "$found"
}

# A pre-release without a section of its own has that of the version it leads to.
notes() {
	local wanted text
	for wanted in "$1" "${1%%-*}"; do
		text=$(awk -v wanted="$wanted" \
			'/^## / { on = ($2 == wanted); next } on' "$root/CHANGELOG.md")
		if [[ $text == *[![:space:]]* ]]; then
			printf '%s\n' "$text"
			return
		fi
	done
	die "CHANGELOG.md has nothing under '## $1'"
}

# deploy/compose.yaml with the image in place of the build, and the script that it mounts from the
# checkout written into it.
compose() {
	printf '# Kurogane %s, from its release. Settings go in .env beside this file; see\n' "$(version)"
	printf '# https://github.com/%s/blob/master/docs/install.md\n' "$repository"
	awk -v image="$1" '
		{ sub(/\r$/, "") }
		# The first file is the script. Compose reads a $ as a variable unless it is doubled.
		NR == FNR {
			gsub(/\$/, "$$")
			script = script ($0 == "" ? "" : "        " $0) "\n"
			next
		}
		# The comment at the top is for a checkout.
		!body && /^#/ { next }
		{ body = 1 }
		$0 == "    entrypoint: [bash, /init-secrets.sh]" {
			printf "    entrypoint:\n      - bash\n      - -c\n      - |\n%s", script
			replaced++
			next
		}
		/- \.\/init-secrets\.sh:/ { replaced++; next }
		$0 == "    build:" {
			print "    image: " image
			building = 1
			replaced++
			next
		}
		building && /^      / { next }
		{ building = 0; print }
		END { if (replaced != 3) exit 1 }
	' "$root/deploy/init-secrets.sh" "$root/deploy/compose.yaml" ||
		die 'deploy/compose.yaml is no longer what this expects'
}

assets() { # directory, image
	local directory=$1 released
	released=$(version)
	cp "$root/deploy/akagane.service" "$directory/"
	# The script installs the version of the release it came from.
	sed "s/^version=\r\?\$/version=$released/" "$root/deploy/install-node.sh" >"$directory/install-node.sh"
	grep -qx "version=$released" "$directory/install-node.sh" ||
		die "deploy/install-node.sh has no line 'version='"
	compose "$2" >"$directory/compose.yaml"
	cp "$root/LICENSE" "$root/THIRD_PARTY_NOTICES.md" "$directory/"
	"$root/tools/rust-licenses.sh" "$directory/rust-licenses.txt"
	rm -f "$directory/SHA256SUMS"
	(cd "$directory" && sha256sum -- * >SHA256SUMS)
}

# A database that has run a migration never takes another version of it, so the panel would not
# start. New files are fine; a released one that is edited, renamed or removed is not.
migrations() {
	local changed
	changed=$(git -C "$root" diff --no-renames --name-only --diff-filter=a "$1" HEAD -- migrations) ||
		die "could not compare the migrations with $1"
	[[ -z $changed ]] || die "these migrations were released in $1 and have changed since:
$changed"
}

check() {
	local released tag found passed earlier
	released=$(version)
	notes "$released" >/dev/null
	earlier=$(latest_tag)
	[[ -z $earlier ]] || migrations "refs/tags/$earlier"
	# Only a pushed tag publishes. A run by hand builds what is there.
	if [[ ${GITHUB_EVENT_NAME:-} != push ]]; then
		echo "dry run of $released: nothing is published"
		return
	fi
	tag=v$released
	[[ $GITHUB_REF_TYPE == tag && $GITHUB_REF_NAME == "$tag" ]] ||
		die "the tag is '$GITHUB_REF_NAME' but Cargo.toml says $released, so it must be '$tag'"
	git -C "$root" merge-base --is-ancestor "$GITHUB_SHA" origin/master ||
		die "$GITHUB_SHA is not on master"
	passed=$(gh api "repos/$repository/actions/workflows/ci.yml/runs?head_sha=$GITHUB_SHA&branch=master&event=push" \
		--jq '[.workflow_runs[] | select(.conclusion == "success")] | length')
	[[ $passed =~ ^[1-9][0-9]*$ ]] ||
		die "CI has not passed for $GITHUB_SHA on master. Run this again once it has."
	if found=$(gh release view "$tag" --repo "$repository" --json isDraft --jq .isDraft 2>&1); then
		[[ $found == true ]] || die "$tag is released. A version is never replaced."
	else
		[[ $found == *'release not found'* ]] || die "could not ask whether $tag is released: $found"
	fi
}

# The tag of the newest release, pre-releases included; nothing before the first.
latest_tag() {
	gh release list --repo "$repository" --exclude-drafts --limit 1 --json tagName --jq '.[].tagName'
}

previous() {
	local tag
	tag=$(latest_tag)
	if [[ -n $tag ]]; then
		echo "ghcr.io/sinnafuls/kurogane:${tag#v}"
	else
		echo "$first"
	fi
}

newest() {
	local stable
	stable=$(gh release list --repo "$repository" --exclude-drafts --exclude-pre-releases \
		--limit 1000 --json tagName --jq '.[].tagName')
	[[ $(printf '%s\nv%s\n' "$stable" "$1" | sort -V | tail -n 1) == "v$1" ]]
}

case ${1:-} in
version | check | previous) "$1" ;;
notes | newest | compose | migrations) "$1" "${2:?}" ;;
assets) assets "$(cd "${2:?}" && pwd)" "${3:?}" ;;
*) die 'see the top of this script for its commands' ;;
esac
