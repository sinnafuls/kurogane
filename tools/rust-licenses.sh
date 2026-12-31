#!/usr/bin/env bash
# Writes the licences of the Rust code that is compiled into the panel, the daemon, the
# command line client and the extensions that ship with the panel, for the image and the release files to carry.
#
#     tools/rust-licenses.sh web/build/rust-licenses.txt
#
# Written into web/build before the panel is compiled, the panel serves it at /rust-licenses.txt.
# Needs cargo and python3. The list is what Cargo.lock holds for the targets that are built.
set -euo pipefail
if [[ $# -ne 1 ]]; then
	echo "usage: tools/rust-licenses.sh OUTPUT" >&2
	exit 2
fi
output=$(realpath -m -- "$1")
cd "$(dirname "$0")/.."

python3 - "$output" <<'PYTHON'
import json, os, re, subprocess, sys

linux = [f"{arch}-unknown-linux-{libc}" for arch in ("x86_64", "aarch64") for libc in ("gnu", "musl")]
builds = [
    (".", ["kurogane", "akagane", "shirogane", "kurogane-mcp"], linux),
]
# Each extension is a project of its own, with a crate named after its folder.
builds += [(f"extensions/{name}", [name], ["wasm32-unknown-unknown"])
           for name in sorted(os.listdir("extensions"))
           if os.path.isfile(f"extensions/{name}/Cargo.toml")]
# Files a crate carries, also beside the C sources it compiles.
named = re.compile(r"(?i)^(un)?(licen[cs]e|copying|copyright|notice)([-_.].*)?$")


def cargo(folder, *args):
    return subprocess.run(["cargo", *args, "--locked"], cwd=folder, check=True,
                          capture_output=True, encoding="utf-8").stdout


def compiled(folder, packages, targets):
    """The crates from outside the workspace that are linked into these packages."""
    wanted = set()
    for target in targets:
        chosen = [part for name in packages for part in ("-p", name)]
        tree = cargo(folder, "tree", "-e", "normal,no-proc-macro", "--target", target,
                     "--prefix", "none", "-f", "{p}", *chosen)
        wanted.update(tuple(line.split()[:2]) for line in tree.splitlines() if line.strip())
    platforms = [part for target in targets for part in ("--filter-platform", target)]
    metadata = json.loads(cargo(folder, "metadata", "--format-version", "1", *platforms))
    return [p for p in metadata["packages"]
            if p["source"] and (p["name"], "v" + p["version"]) in wanted]


def files_of(package):
    root = os.path.dirname(package["manifest_path"])
    found = []
    for folder, folders, files in os.walk(root):
        folders[:] = sorted(f for f in folders if f not in ("tests", "benches", "examples", "target"))
        found += [os.path.join(folder, f) for f in sorted(files)
                  if named.match(f) and not f.endswith(".rs")]
    if package.get("license_file"):
        given = os.path.normpath(os.path.join(root, package["license_file"]))
        if given not in map(os.path.normpath, found):
            found.append(given)
    texts = []
    for path in found:
        with open(path, encoding="utf-8", errors="replace") as file:
            texts.append(file.read().replace("\r\n", "\n").strip())
    return [text for text in texts if text]


MIT = """MIT License

Copyright (c) {holders}

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT
OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""

BSD3 = """Copyright (c) {holders}

Redistribution and use in source and binary forms, with or without modification, are permitted
provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions
   and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice, this list of
   conditions and the following disclaimer in the documentation and/or other materials provided
   with the distribution.
3. Neither the name of the copyright holder nor the names of its contributors may be used to
   endorse or promote products derived from this software without specific prior written
   permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR
IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND
FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR
CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER
IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT
OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE."""

crates = {}
for build in builds:
    for package in compiled(*build):
        crates[f"{package['name']} {package['version']} ({package['license']})"] = package
texts = {title: files_of(package) for title, package in crates.items()}
every = sorted({text for found in texts.values() for text in found}, key=lambda t: (len(t), t))


def apache(llvm):
    """The Apache licence as one of the crates carries it."""
    for text in every:
        if ("TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION" in text
                and ("LLVM Exceptions" in text) == llvm):
            return text
    sys.exit("no crate carries the Apache licence")


# Some crates name a licence and carry no file of it.
for title, package in crates.items():
    if texts[title]:
        continue
    expression = package["license"] or ""
    holders = ", ".join(package["authors"]) or f"the authors of {package['name']}"
    if "LLVM-exception" in expression:
        texts[title] = [apache(True)]
    elif re.search(r"\bMIT\b", expression):
        texts[title] = [MIT.format(holders=holders)]
    elif "Apache-2.0" in expression:
        texts[title] = [f"Copyright (c) {holders}", apache(False)]
    elif expression == "BSD-3-Clause":
        texts[title] = [BSD3.format(holders=holders)]
    else:
        sys.exit(f"{title} carries no licence file, and this script has no text for its licence")

# The standard library, and the C library that is linked into the released binaries.
texts["Rust standard library (MIT OR Apache-2.0)"] = [MIT.format(holders="The Rust Project Contributors")]
texts["musl libc, in the daemon and the command line client (MIT)"] = [MIT.format(holders="2005-2020 Rich Felker, et al.")]

# Each text once, with everything it covers.
covers = {}
for title, found in texts.items():
    for text in found:
        covers.setdefault(text, set()).add(title)
sections = sorted((sorted(titles), text) for text, titles in covers.items())
rule = "\n\n" + "-" * 80 + "\n\n"
os.makedirs(os.path.dirname(sys.argv[1]), exist_ok=True)
with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as file:
    file.write("The Kurogane panel, daemon, command line client and extensions include this Rust code.")
    for titles, text in sections:
        file.write(rule + "\n".join(titles) + "\n\n" + text)
    file.write("\n")
print(f"wrote the licences of {len(crates)} crates to {sys.argv[1]}", file=sys.stderr)
PYTHON
