#!/bin/sh
# Prints the licences of everything that is built into the programs. Fails if one is
# not on the list of those that may be distributed with an MIT-licensed program.
set -eu
cd "$(dirname "$0")/.."
cargo metadata --locked --format-version 1 | python3 -I -c '
import json, pathlib, re, sys
allowed = {"MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "ISC", "BSD-1-Clause", "BSD-2-Clause", "BSD-3-Clause",
           "Zlib", "Unicode-3.0", "0BSD", "Unlicense", "CC0-1.0", "MIT-0", "OpenSSL", "CDLA-Permissive-2.0"}
bad = []
for p in sorted(json.load(sys.stdin)["packages"], key=lambda p: p["name"]):
    if p["source"] is None:
        continue  # our own
    licence = (p["license"] or "").replace("/", " OR ")
    # Every part joined by AND must have an allowed choice.
    parts = re.split(r"\s+AND\s+", licence.replace("(", "").replace(")", ""))
    if not all(any(c.strip() in allowed for c in part.split(" OR ")) for part in parts):
        bad.append(p["name"] + ": " + licence)
    print("=" * 78 + "\n" + p["name"], p["version"], "-", licence, "\n" + (p["repository"] or ""))
    for f in sorted(pathlib.Path(p["manifest_path"]).parent.iterdir()):
        if f.is_file() and re.match(r"(?i)licen[cs]e|copying|notice|unlicense", f.name):
            print("\n--- " + f.name + "\n" + f.read_text(errors="replace").strip())
if bad:
    sys.exit("licences to look at: " + "; ".join(bad))
'
