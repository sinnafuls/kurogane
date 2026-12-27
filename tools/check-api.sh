#!/usr/bin/env bash
# Regenerates the OpenAPI document and the TypeScript client, and fails if that changed them.
set -euo pipefail
cd "$(dirname "$0")/.."

document=docs/api/openapi.json
client=web/src/lib/api/schema.d.ts

# Written elsewhere first, so a failed build does not leave an empty document.
new=$(mktemp)
trap 'rm -f "$new"' EXIT
tools/trim-target.sh
cargo run --quiet --locked -p kurogane -- openapi >"$new"
cat "$new" >"$document"
(cd web && pnpm api:types)

if ! git diff --exit-code -- "$document" "$client" ||
	[[ -n $(git ls-files --others --exclude-standard -- "$document" "$client") ]]; then
	git status --short -- "$document" "$client" >&2
	echo "The API document or TypeScript client was out of date. It has been regenerated: commit the result." >&2
	exit 1
fi
echo "API document and TypeScript client are current"
