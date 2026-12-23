#!/usr/bin/env bash
set -euo pipefail
python3 - "$@" <<'PY'
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib

repo = Path.cwd()
binary = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else repo / "target/debug/crema-app"
assert binary.is_file(), "Build crema-app before running this check"
work = Path(tempfile.mkdtemp(prefix="crema-organization-check-"))
photos = work / "photos"
for name in ["a/one.jpg", "b/two.jpg"]:
    path = photos / name
    path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(repo / "fixtures/raw/IMG_4002.JPG", path)
originals = {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in photos.rglob("*.jpg")}
env = os.environ.copy()
env["CREMA_CONFIG_DIR"] = str(work / "config")
env["CREMA_CACHE_DIR"] = str(work / "cache")
env["CREMA_DATA_DIR"] = str(work / "data")

def run(name, steps, folder=False):
    env["CREMA_SCREENSHOT"] = str(work / f"{name}.png")
    env["CREMA_SCRIPT"] = steps + " wait-thumbs"
    with (work / f"{name}.log").open("w") as log:
        result = subprocess.run([str(binary)] + ([str(photos)] if folder else []), env=env, stdout=log, stderr=subprocess.STDOUT, timeout=180)
    assert result.returncode == 0, f"App run failed. Read {work / (name + '.log')}"
    assert "script failed" not in (work / f"{name}.log").read_text()

run("create", f"wait-scan key:cmd+a album-from-selection:Travel album-save wait-scan dump:{work}/manual.txt smart-new:Keepers smart-rating:4 smart-prefix:one album-save wait-scan dump:{work}/empty-smart.txt organization-dump:{work}/definitions.txt", True)
assert len((work / "manual.txt").read_text().splitlines()) == 2
assert (work / "empty-smart.txt").read_text() == ""
config = tomllib.loads((work / "config/config.toml").read_text())
albums = config["organization"]["albums"]
assert len(albums) == 2
assert len(albums[0]["kind"]["members"]) == 2
assert not list(photos.rglob("*.xmp")), "Organization operations wrote a sidecar"
run("smart-updates", f"wait-scan album-open:Travel wait-scan click:0 key:5 wait-writes album-open:Keepers wait-scan dump:{work}/smart.txt click:0 key:3 wait-writes dump:{work}/smart-after.txt")
assert len((work / "smart.txt").read_text().splitlines()) == 1
assert (work / "smart-after.txt").read_text() == ""
sidecars = {p: p.read_bytes() for p in photos.rglob("*.xmp")}
run("undo-remove", f"wait-scan album-open:Travel wait-scan key:cmd+a album-remove dump:{work}/empty-manual.txt refresh wait-scan album-undo-remove wait-scan dump:{work}/restored-manual.txt")
assert (work / "empty-manual.txt").read_text() == ""
assert len((work / "restored-manual.txt").read_text().splitlines()) == 2
assert {p: p.read_bytes() for p in photos.rglob("*.xmp")} == sidecars, "Recovery changed sidecars"
restored = tomllib.loads((work / "config/config.toml").read_text())
assert len(restored["organization"]["albums"][0]["kind"]["members"]) == 2
run("remove", f"wait-scan album-open:Travel wait-scan click:0 album-remove dump:{work}/removed.txt organization-dump:{work}/after-remove.txt")
assert len((work / "removed.txt").read_text().splitlines()) == 1
run("restart", f"wait-scan dump:{work}/restart.txt album-edit:Travel album-name:Renamed album-save wait-scan organization-dump:{work}/renamed.txt")
assert len((work / "restart.txt").read_text().splitlines()) == 1
assert "Renamed" in (work / "renamed.txt").read_text()
for path, digest in originals.items():
    assert hashlib.sha256(Path(path).read_bytes()).hexdigest() == digest, f"Photo changed {path}"
print(f"Organization check passed. Screenshots, logs, and config are in {work}")
PY
