#!/usr/bin/env python3
"""Print the licenses of everything compiled into Crema for one platform.

usage: scripts/third-party-licenses.py [TARGET]

Every package's own license files are used. A package published without one gets the standard
text of a license it offers, with its authors. A package that offers none of those stops the
script, so that nothing is left out in silence.
"""

import json
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEXTS = ROOT / "assets" / "licenses"
# In the order they are preferred for a package that has no license file.
STANDARD = ["MIT", "ISC", "BSD-3-Clause", "Apache-2.0", "CC0-1.0"]
FILES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")
PROGRAMS = {"crema-app", "crema-cli"}
RULE = "=" * 78


def compiled_in(target):
    """The third-party packages that end up in the two programs."""
    command = ["cargo", "metadata", "--locked", "--format-version", "1"]
    out = subprocess.run(
        [*command, "--filter-platform", target], cwd=ROOT, stdout=subprocess.PIPE, check=True
    )
    metadata = json.loads(out.stdout)
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    todo = [i for i in metadata["workspace_members"] if packages[i]["name"] in PROGRAMS]
    assert len(todo) == len(PROGRAMS)
    seen = set(todo)
    while todo:
        for dep in nodes[todo.pop()]["deps"]:
            normal = any(kind["kind"] is None for kind in dep["dep_kinds"])
            if normal and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    third = [packages[i] for i in seen if packages[i]["source"]]
    return sorted(third, key=lambda p: (p["name"], p["version"]))


def texts(package):
    """The license texts of a package."""
    folder = Path(package["manifest_path"]).parent
    own = sorted(
        f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(FILES)
    )
    if own:
        return [f.read_text(encoding="utf-8", errors="replace").strip() for f in own]
    offered = (package["license"] or "").replace("/", " ").replace("(", " ").replace(")", " ")
    for name in STANDARD:
        if name in offered.split():
            authors = ", ".join(package["authors"]) or f"the {package['name']} authors"
            text = (TEXTS / f"{name}.txt").read_text(encoding="utf-8").strip()
            return [f"Copyright: {authors}\n\n{text}"]
    sys.exit(f"{package['name']} {package['version']}: no license file, and {offered!r}")


def main():
    target = sys.argv[1] if len(sys.argv) > 1 else "x86_64-unknown-linux-gnu"
    packages = compiled_in(target)
    holders = defaultdict(list)
    for package in packages:
        for text in texts(package):
            holders[text].append(f"{package['name']} {package['version']}")

    rawler = next(p for p in packages if p["name"] == "rawler")
    print("Crema is under the MIT license, in LICENSE. It is built from the work of others:")
    print("the packages below, the Rust standard library (MIT or Apache-2.0), and three fonts.")
    print()
    print(f"rawler {rawler['version']}, which decodes RAW files, is under the GNU Lesser General")
    print("Public License 2.1. Its source is at")
    print(f"https://crates.io/crates/rawler/{rawler['version']}. To run Crema with a rawler you")
    print("changed, build Crema from its source with your copy named under [patch.crates-io] in")
    print("Cargo.toml.")
    print()
    for package in packages:
        where = package["repository"] or f"https://crates.io/crates/{package['name']}"
        print(f"{package['name']} {package['version']}: {package['license']}, {where}")
    for text, names in sorted(holders.items(), key=lambda held: held[1]):
        print(f"\n{RULE}\n{', '.join(names)}\n{RULE}\n\n{text}")
    print(f"\n{RULE}\nThe fonts Fira Sans, Cantarell, and Iced's icons\n{RULE}\n")
    print((TEXTS / "OFL-1.1.txt").read_text(encoding="utf-8").strip())


if __name__ == "__main__":
    main()
