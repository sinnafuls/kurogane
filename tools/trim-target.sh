#!/usr/bin/env bash
# Keeps Cargo's build folder from growing without end: Cargo never removes what earlier builds
# left. Above the limit the incremental cache goes first, and if that is not enough, everything.
# The next build then makes what it needs again. The scripts that build run this first; do not
# run it while Cargo is building into the same folder.
#
#   KUROGANE_TARGET_MAX_GB=10 tools/trim-target.sh
set -euo pipefail
cd "$(dirname "$0")/.."

target=${CARGO_TARGET_DIR:-target}
limit=${KUROGANE_TARGET_MAX_GB:-10}
[[ $limit =~ ^[0-9]+$ ]] || {
	echo "KUROGANE_TARGET_MAX_GB must be a whole number, not '$limit'" >&2
	exit 2
}
[[ -d $target ]] || exit 0

too_big() { (($(du -sk "$target" | cut -f1) > limit * 1024 * 1024)); }

too_big || exit 0
echo "$target is larger than $limit GB: removing the incremental cache"
rm -rf "$target"/*/incremental
too_big || exit 0
echo "$target is still larger than $limit GB: removing all of it"
cargo clean
