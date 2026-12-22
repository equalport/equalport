"""Writes the licences of everything that is linked into a download.

    python3 tools/licenses.py x86_64-pc-windows-msvc > THIRD-PARTY-LICENSES.txt
"""

import json
import pathlib
import subprocess
import sys

target = sys.argv[1]
sys.stdout.reconfigure(encoding="utf-8", newline="\n")


def cargo(*args):
    return subprocess.run(["cargo", *args, "--locked"], check=True, capture_output=True, encoding="utf-8").stdout


tree = cargo("tree", "--target", target, "--edges", "normal", "--prefix", "none", "--format", "{p}")
linked = {tuple(line.split()[:2]) for line in tree.splitlines()}
packages = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", target))["packages"]

# Crates share the same few licences, so print each text once.
texts = {}
for p in sorted(packages, key=lambda p: (p["name"], p["version"])):
    if p["name"] == "equalport" or (p["name"], "v" + p["version"]) not in linked:
        continue
    print(f"{p['name']} {p['version']}: {p['license'] or 'see its licence file'}  {p['repository'] or ''}")
    folder = pathlib.Path(p["manifest_path"]).parent
    for file in sorted(folder.iterdir()):
        if file.is_file() and file.name.upper().startswith(("LICEN", "COPYING", "NOTICE", "UNLICENSE")):
            text = file.read_text(encoding="utf-8", errors="replace").strip()
            texts.setdefault(text, []).append(p["name"])

for text, names in texts.items():
    print(f"\n{'=' * 80}\n{', '.join(names)}\n{'-' * 80}\n{text}")
