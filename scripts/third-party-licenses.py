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
NAMED = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE")
# Folders of a package that are not compiled into anything that uses it.
ASIDE = {"tests", "benches", "examples", "fuzz"}
# The fonts compiled in: the package and file each is in, and the lines of the notice it
# carries.
FONTS = [
    (
        "iced_graphics",
        "fonts/FiraSans-Regular.ttf",
        ["Digitized data copyright 2012-2016, The Mozilla Foundation and Telefonica S.A."],
    ),
    (
        "sctk-adwaita",
        "src/title/Cantarell-Regular.ttf",
        [
            "Copyright (c) 2009-2011, Understanding Limited (dave@understandinglimited.com),",
            "Copyright (c) 2010-2011, Jakub Steiner (jimmac@gmail.com).",
        ],
    ),
    (
        "iced_graphics",
        "fonts/Iced-Icons.ttf",
        ["Copyright (C) 2020 by original authors @ fontello.com"],
    ),
]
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


def license_files(folder):
    """The license files of a package, and of what it took over from others."""
    for path in sorted(folder.rglob("*")):
        inside = path.relative_to(folder)
        named = path.suffix != ".rs" and any(name in path.name.upper() for name in NAMED)
        if path.is_file() and not ASIDE.intersection(inside.parts):
            if named or inside.parent.name == "LICENSES":
                yield inside


def texts(package):
    """The license texts of a package, each with whose it is."""
    name = f"{package['name']} {package['version']}"
    folder = Path(package["manifest_path"]).parent
    files = list(license_files(folder))
    found = [
        (
            name if len(f.parts) == 1 else f"{name} ({f})",
            (folder / f).read_text(encoding="utf-8", errors="replace").strip(),
        )
        for f in files
    ]
    if any(len(f.parts) == 1 for f in files):
        return found
    offered = (package["license"] or "").replace("/", " ").replace("(", " ").replace(")", " ")
    for standard in STANDARD:
        if standard in offered.split():
            authors = ", ".join(package["authors"]) or f"the {package['name']} authors"
            text = (TEXTS / f"{standard}.txt").read_text(encoding="utf-8").strip()
            return [(name, f"Copyright: {authors}\n\n{text}"), *found]
    sys.exit(f"{name}: no license file, and {offered!r}")


def font_notices(packages):
    """The notices of the fonts, once each is seen to be the one in its font."""
    folders = {p["name"]: Path(p["manifest_path"]).parent for p in packages}
    for package, file, notice in FONTS:
        if package in folders:
            font = (folders[package] / file).read_bytes()
            if not all(line.encode("utf-16-be") in font for line in notice):
                sys.exit(f"{package}: {file} has another copyright notice now")
            yield "\n".join([f"{Path(file).stem}:", *notice])


def main():
    target = sys.argv[1] if len(sys.argv) > 1 else "x86_64-unknown-linux-gnu"
    packages = compiled_in(target)
    holders = defaultdict(list)
    for package in packages:
        for holder, text in texts(package):
            holders[text].append(holder)

    rawler = next(p for p in packages if p["name"] == "rawler")
    print("Crema is under the MIT license, in LICENSE. It is built from the work of others:")
    print("the packages below, the Rust standard library (MIT or Apache-2.0), and some fonts.")
    print()
    print(f"rawler {rawler['version']}, which decodes RAW files, is under the GNU Lesser General")
    print("Public License 2.1. Its source is at")
    print(f"https://crates.io/crates/rawler/{rawler['version']}. To run Crema with a rawler you")
    print("changed, build Crema from its source with your copy named under [patch.crates-io] in")
    print("Cargo.toml.")
    print()
    if any(p["name"] == "wayland-protocols-plasma" for p in packages):
        print("wayland-protocols-plasma holds descriptions of KDE's window protocols, some under the")
        print("GNU Lesser General Public License 2.1 or later. The same way replaces them.")
        print()
    for package in packages:
        where = package["repository"] or f"https://crates.io/crates/{package['name']}"
        print(f"{package['name']} {package['version']}: {package['license']}, {where}")
    for text, names in sorted(holders.items(), key=lambda held: held[1]):
        print(f"\n{RULE}\n{', '.join(names)}\n{RULE}\n\n{text}")
    print(f"\n{RULE}\nThe fonts\n{RULE}\n")
    print("\n\n".join(font_notices(packages)), end="\n\n")
    print((TEXTS / "OFL-1.1.txt").read_text(encoding="utf-8").strip())


if __name__ == "__main__":
    main()
