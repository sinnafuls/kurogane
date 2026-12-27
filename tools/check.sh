#!/usr/bin/env bash
# The checks CI runs. `tools/check.sh` runs all of these, or name the ones you want:
#   tools/check.sh fmt clippy
# `test` needs DATABASE_URL; the web checks need `pnpm install` in web/.
# Also: tools/check-api.sh, tools/e2e.sh and tools/smoke.sh.
set -euo pipefail
cd "$(dirname "$0")/.."

pins() {
	local rust
	rust=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
	if ! grep -q "^FROM rust:$rust-" deploy/Dockerfile; then
		echo "deploy/Dockerfile does not build with Rust $rust from rust-toolchain.toml" >&2
		return 1
	fi
}

fmt() { cargo fmt --all --check; }
clippy() { cargo clippy --workspace --all-targets --locked -- -D warnings; }
tests() { cargo test --workspace --locked; }
deny() { cargo deny --locked check; }
licenses() {
	node --test tools/check-licenses.test.mjs
	node tools/check-licenses.mjs
}
svelte() { (cd web && pnpm check); }
prettier() { (cd web && pnpm format:check); }
build() { (cd web && pnpm build); }
workflows() {
	docker run --rm -v "$PWD:/repo:ro" -w /repo \
		rhysd/actionlint:1.7.12@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667 -color
}

checks=("$@")
if [[ ${#checks[@]} -eq 0 ]]; then
	checks=(pins workflows fmt clippy test deny licenses svelte prettier build)
fi
for check in "${checks[@]}"; do
	case $check in
	test) check=tests ;;
	pins | workflows | fmt | clippy | deny | licenses | svelte | prettier | build) ;;
	*)
		echo "unknown check: $check" >&2
		exit 2
		;;
	esac
	echo "== $check"
	"$check"
done
