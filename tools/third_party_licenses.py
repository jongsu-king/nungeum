"""Collect the license texts of every crate compiled into the program.

Usage: python tools/third_party_licenses.py TARGET OUTPUT
"""
import json
import pathlib
import subprocess
import sys

target, output = sys.argv[1:3]
meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
    check=True, capture_output=True, encoding="utf-8").stdout)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
seen, todo = set(), [meta["resolve"]["root"]]
while todo:
    i = todo.pop()
    if i in seen:
        continue
    seen.add(i)
    # Normal dependencies only: build and test tools are not in the program.
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
seen.discard(meta["resolve"]["root"])

out = ["Licenses of the third-party crates in nungeum", ""]
for p in sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"])):
    out += ["=" * 78, f'{p["name"]} {p["version"]}  ({p["license"]})', p["repository"] or "", ""]
    folder = pathlib.Path(p["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")))
    if not files:
        out += ["(no license file in the crate; see the repository above)", ""]
        print("no license file:", p["name"], p["license"])
    for f in files:
        out += [f"--- {f.name}", f.read_text(encoding="utf-8", errors="replace").strip(), ""]
pathlib.Path(output).write_text("\n".join(out), encoding="utf-8")
print(len(seen), "crates")
