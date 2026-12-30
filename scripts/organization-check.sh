#!/usr/bin/env bash
set -euo pipefail
unset CDPATH
root=$(cd "$(dirname "$0")/.." && pwd)
source "$root/scripts/check-workdir.sh"
check_artifact_paths
python3 -I - "$0" "$@" <<'PY'
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib

repo = Path(sys.argv.pop(1)).resolve().parent.parent
raw = Path(os.environ.get("CREMA_TEST_PHOTOS") or repo / "fixtures/raw")
binary = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else repo / "target/debug/crema-app"
assert binary.is_file(), "Build crema-app before running this check"
work = Path(tempfile.mkdtemp(dir=os.environ["TMPDIR"], prefix="crema-organization-check-")).resolve()
photos = work / "photos"
for name in ["a/one.jpg", "b/two.jpg"]:
    path = photos / name
    path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(raw / "IMG_4002.JPG", path)
originals = {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in photos.rglob("*.jpg")}
env = os.environ.copy()
env["CREMA_CONFIG_DIR"] = str(work / "config")
env["CREMA_CACHE_DIR"] = str(work / "cache")
env["CREMA_DATA_DIR"] = str(work / "data")
env["CREMA_WINDOW"] = "1280x860"

def run(name, steps, folder=False):
    env["CREMA_SCREENSHOT"] = str(work / f"{name}.png")
    env["CREMA_SCRIPT"] = steps + " wait-thumbs"
    with (work / f"{name}.log").open("w") as log:
        result = subprocess.run([str(binary)] + ([str(photos)] if folder else []), cwd=work, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=180)
    log = (work / f"{name}.log").read_text()
    assert result.returncode == 0 and "script failed" not in log, log
    assert (work / f"{name}.png").stat().st_size > 0

run("create", "wait-scan key:cmd+a album-from-selection:Travel album-save wait-scan dump:manual.txt filter-type:raw-jpeg dump:pairs.txt filter-type:any smart-new:Keepers smart-type:jpeg smart-rating:4 smart-prefix:one album-save wait-scan dump:empty-smart.txt organization-dump:definitions.txt", True)
assert len((work / "manual.txt").read_text().splitlines()) == 2
assert (work / "pairs.txt").read_text() == ""
assert (work / "empty-smart.txt").read_text() == ""
config = tomllib.loads((work / "config/config.toml").read_text())
albums = config["organization"]["albums"]
assert len(albums) == 2
assert albums[1]["kind"]["rules"]["file_type"] == "jpeg"
assert len(albums[0]["kind"]["members"]) == 2
assert not list(photos.rglob("*.xmp")), "Organization operations wrote a sidecar"
run("smart-updates", "wait-scan album-open:Travel wait-scan click:0 key:5 wait-writes album-open:Keepers wait-scan dump:smart.txt filter-rating:exact-4 dump:four.txt filter-rating:exact-5 filter-flag:picked dump:picks.txt filter-flag:none dump:five.txt key:cmd+l click:0 key:3 wait-writes dump:smart-after.txt")
assert len((work / "smart.txt").read_text().splitlines()) == 1
assert (work / "four.txt").read_text() == ""
assert (work / "picks.txt").read_text() == ""
assert (work / "five.txt").read_text() == (work / "smart.txt").read_text()
assert (work / "smart-after.txt").read_text() == ""
sidecars = {p: p.read_bytes() for p in photos.rglob("*.xmp")}
assert len(sidecars) == 1, "The rating should create one sidecar"
run("undo-remove", "wait-scan album-open:Travel wait-scan key:cmd+a album-remove dump:empty-manual.txt refresh wait-scan album-undo-remove wait-scan dump:restored-manual.txt")
assert (work / "empty-manual.txt").read_text() == ""
assert len((work / "restored-manual.txt").read_text().splitlines()) == 2
assert {p: p.read_bytes() for p in photos.rglob("*.xmp")} == sidecars, "Recovery changed sidecars"
restored = tomllib.loads((work / "config/config.toml").read_text())
assert len(restored["organization"]["albums"][0]["kind"]["members"]) == 2
run("remove", "wait-scan album-open:Travel wait-scan click:0 album-remove dump:removed.txt organization-dump:after-remove.txt")
assert len((work / "removed.txt").read_text().splitlines()) == 1
run("restart", "wait-scan dump:restart.txt album-edit:Travel album-name:Renamed album-save wait-scan organization-dump:renamed.txt")
assert len((work / "restart.txt").read_text().splitlines()) == 1
assert "Renamed" in (work / "renamed.txt").read_text()
assert {p: p.read_bytes() for p in photos.rglob("*.xmp")} == sidecars, "Album changes rewrote a sidecar"
run("edits", "wait-scan filter-edits:unedited dump:ready.txt open:0 wait-render edit:tone.exposure=0.5 wait-render wait-writes key:Escape dump:finished.txt filter-edits:edited dump:worked.txt smart-new:Developed smart-edits:edited album-save wait-scan key:cmd+l dump:developed.txt")
assert (work / "ready.txt").read_text() == (work / "removed.txt").read_text()
assert (work / "finished.txt").read_text() == ""
assert (work / "worked.txt").read_text() == (work / "ready.txt").read_text()
assert (work / "developed.txt").read_text() == (work / "worked.txt").read_text()
after_edit = {p: p.read_bytes() for p in photos.rglob("*.xmp")}
assert len(after_edit) == 2
run("edited-restart", "wait-scan dump:reopened.txt filter-edits:unedited dump:opposite.txt")
assert (work / "reopened.txt").read_text() == (work / "worked.txt").read_text()
assert (work / "opposite.txt").read_text() == ""
assert {p: p.read_bytes() for p in photos.rglob("*.xmp")} == after_edit, "Filtering changed a sidecar"
for path, digest in originals.items():
    assert hashlib.sha256(Path(path).read_bytes()).hexdigest() == digest, f"Photo changed {path}"
print(f"Organization check passed. Screenshots, logs, and config are in {work}")
PY
