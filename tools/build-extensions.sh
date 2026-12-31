#!/usr/bin/env bash
# Builds the extensions that ship with the panel: one OUT_DIR/<name>.zip for each folder of
# extensions/, the same bytes for the same sources. The panel reads such a folder through KUROGANE_EXTENSIONS_DIR. Needs Rust with the
# target wasm32-unknown-unknown, and python3.
set -euo pipefail

out=${1:?usage: tools/build-extensions.sh OUT_DIR}
mkdir -p "$out"
out=$(cd "$out" && pwd)
cd "$(dirname "$0")/.."

# Panic messages hold the paths of dependencies. Without this the bytes differ with Cargo's home.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"

for source in extensions/*/; do
	name=$(basename "$source")
	target=${CARGO_TARGET_DIR:-$PWD/$source/target}
	CARGO_TARGET_DIR=$target cargo build --release --locked \
		--manifest-path "$source/Cargo.toml" --target wasm32-unknown-unknown
	python3 - "$source" "$target/wasm32-unknown-unknown/release/${name//-/_}.wasm" "$out/$name.zip" <<'PY'
import pathlib, sys, zipfile

source, module, out = map(pathlib.Path, sys.argv[1:])
files = {"extension.json": source / "extension.json", "server.wasm": module}
for path in (source / "ui").rglob("*"):
    if path.is_file():
        files[path.relative_to(source).as_posix()] = path

with zipfile.ZipFile(out, "w") as archive:
    for name in sorted(files):
        # Fixed time, owner and mode, so that only the contents count.
        entry = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
        entry.create_system = 3
        entry.external_attr = 0o100644 << 16
        entry.compress_type = zipfile.ZIP_DEFLATED
        archive.writestr(entry, files[name].read_bytes(), compresslevel=9)
PY
done
