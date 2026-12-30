#!/usr/bin/env bash
# The checks CI runs. `tools/check.sh` runs all of these, or name the ones you want:
#   tools/check.sh fmt clippy
# `test` needs DATABASE_URL; the web checks need `pnpm install` in web/. `installer` needs Docker.
# `daemon` needs Docker, iptables, iproute2, python3 and root, for which it uses sudo.
# Also: tools/check-api.sh, tools/check-databases.sh, tools/check-backup-storage.sh, tools/e2e.sh
# and tools/smoke.sh.
set -euo pipefail
cd "$(dirname "$0")/.."

pins() {
	local rust
	rust=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
	if ! grep -q "^FROM rust:$rust-" deploy/Dockerfile; then
		echo "deploy/Dockerfile does not build with Rust $rust from rust-toolchain.toml" >&2
		return 1
	fi
	local version
	version=$(<deploy/installer/VERSION)
	if ! grep -q "kurogane-installer:$version\$" web/src/lib/features/templates/starter.ts; then
		echo "starter.ts does not name installer image $version from deploy/installer/VERSION" >&2
		return 1
	fi
}

fmt() { cargo fmt --all --check; }
# The extensions that ship with the panel are Cargo projects of their own.
extensions() {
	local source manifest
	for source in extensions/*/; do
		manifest=$source/Cargo.toml
		cargo fmt --manifest-path "$manifest" --check
		cargo clippy --manifest-path "$manifest" --all-targets --locked -- -D warnings
		cargo test --manifest-path "$manifest" --locked
	done
	local out
	out=$(mktemp -d)
	tools/build-extensions.sh "$out"
	rm -rf "$out"
}
clippy() { cargo clippy --workspace --all-targets --locked -- -D warnings; }
tests() {
	cargo test --workspace --exclude akagane --locked
	cargo test -p akagane --bins --locked
}
# The node daemon against a real Docker: every file in its tests/. Only the tests themselves
# run as root, not the build.
daemon() {
	local runner=()
	if [[ $EUID -ne 0 ]]; then
		runner=(--config 'target."cfg(unix)".runner = ["sudo", "-E"]')
	fi
	cargo "${runner[@]}" test -p akagane --test '*' --locked
}
# The installer image and its apt wrapper, run as an install runs: see crates/akagane/src/docker.rs.
installer() {
	local image=kurogane-installer:check
	docker build -t "$image" deploy/installer
	local run=(docker run --rm --network none -v "$PWD/deploy/installer/test.sh:/test.sh:ro")
	"${run[@]}" --user 988:988 --read-only --cap-drop ALL --security-opt no-new-privileges \
		--tmpfs /tmp:rw,exec,nosuid,nodev,size=100m,mode=1777 "$image" bash /test.sh
	"${run[@]}" --user 0:0 "$image" bash /test.sh
}
deny() {
	cargo deny --locked check
	local source
	for source in extensions/*/; do
		cargo deny --manifest-path "$source/Cargo.toml" --config deny.toml --locked check
	done
}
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
	checks=(pins workflows fmt clippy extensions test daemon installer deny licenses svelte prettier build)
fi
tools/trim-target.sh
for check in "${checks[@]}"; do
	case $check in
	test) check=tests ;;
	pins | workflows | fmt | clippy | extensions | daemon | installer | deny | licenses | svelte | prettier | build) ;;
	*)
		echo "unknown check: $check" >&2
		exit 2
		;;
	esac
	echo "== $check"
	"$check"
done
