"""Drive grid, crop, editing and compare in a real window without timing thresholds."""

import hashlib
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parent.parent
PATHS = runpy.run_path(str(ROOT / "scripts/check-workdir.py"))
RAW = PATHS["RAW"]
CLI = ROOT / "target/release/crema"


def render_copy(work, source, dest, size):
    copy = work / source
    shutil.copyfile(RAW / source, copy)
    subprocess.run(
        [CLI, "render", copy, "--long-edge", str(size), "--out", dest],
        check=True,
        timeout=90,
    )


def check(app, work):
    photos = work / "photos"
    photos.mkdir()
    render_copy(work, "IMG_4002.JPG", photos / "00.jpg", 1600)
    render_copy(work, "P8050110.JPG", photos / "01.jpg", 1600)
    render_copy(work, "P8050110.JPG", work / "small.jpg", 320)
    for n in range(2, 50):
        shutil.copyfile(work / "small.jpg", photos / f"{n:02}.jpg")

    def originals():
        return {p.name: hashlib.sha256(p.read_bytes()).digest() for p in photos.glob("*.jpg")}

    before = originals()
    env = dict(
        os.environ,
        CREMA_WINDOW="1280x860",
        CREMA_CONFIG_DIR=str(work / "config"),
        CREMA_CACHE_DIR=str(work / "cache"),
        CREMA_DATA_DIR=str(work / "data"),
    )

    def run(name, steps):
        shot = work / f"{name}.png"
        result = subprocess.run(
            [app, photos],
            cwd=work,
            env=dict(env, CREMA_SCREENSHOT=str(shot), CREMA_SCRIPT=steps),
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=180,
            text=True,
        )
        print(result.stdout, flush=True)
        result.check_returncode()
        assert "script failed" not in result.stdout and shot.stat().st_size > 0
        assert originals() == before, f"{name} changed the photos"
        return result.stdout

    log = run("browse", """
        wait-scan key:Home wait-thumbs dump:before.txt thumb:before.png
        sweep:96 key:End wait-thumbs thumb:last.png key:Home wait-thumbs open wait-render
        key:c wait-render crop:3:2 crop-drag:br=-450:-240/12 crop-drag:rotate=3/12
        wait-render key:Escape wait-render key:Escape wait-writes wait-thumbs
        key:Home key:shift+Right key:k wait-render zoom:100 toggle:sync wait-render
        shot:compare.png pan:right=-240:-160/12 wait-render shot:panned.png
        pan:left=240:160/12 zoom:fit wait-render
        key:Escape wait-thumbs dump:after.txt
    """)
    for step in ("sweep: 50 assets", "crop-drag Pull", "crop-drag Turn", "pan Right", "pan Left"):
        assert f"crema: {step}" in log, step
    assert len((work / "before.txt").read_text().splitlines()) == 50
    assert (work / "before.txt").read_bytes() == (work / "after.txt").read_bytes()
    assert (work / "before.png").read_bytes() != (work / "last.png").read_bytes()
    assert (work / "compare.png").read_bytes() != (work / "panned.png").read_bytes()
    assert not list(photos.glob("*.xmp")), "Browsing or cancelling a crop saved changes"

    log += run("edit", """
        wait-scan key:Home wait-thumbs open wait-render
        drag:tone.exposure=0..1.5/12 wait-render zoom:100 wait-render zoom:fit wait-render
        key:Escape wait-writes wait-thumbs thumb:brighter.png
        open wait-render key:cmd+z wait-render key:Escape wait-writes wait-thumbs thumb:undo.png
    """)
    assert "crema: drag tone.exposure" in log
    readings = re.findall(r"thumb (\w+)\.png: .*?mean ([\d.]+)", log)
    means = {name: float(level) for name, level in readings}
    assert means["brighter"] > means["before"] + 1.0, means
    # The reopened thumbnail can have made a round trip through the JPEG cache.
    assert abs(means["undo"] - means["before"]) < 1.0, means
    assert list(photos.glob("*.xmp")) == [photos / "00.jpg.xmp"]
    assert 'crema:Edits=""' in (photos / "00.jpg.xmp").read_text()

    run("mark", """
        wait-scan key:cmd+a key:4 key:p wait-writes dump:marked.txt
        key:cmd+z wait-writes dump:unpicked.txt key:cmd+z wait-writes dump:restored.txt
    """)
    before_marks = (work / "before.txt").read_text()
    assert (work / "marked.txt").read_text() == before_marks.replace(" 0 None", " 4 Picked")
    assert (work / "unpicked.txt").read_text() == before_marks.replace(" 0 None", " 4 None")
    assert (work / "restored.txt").read_text() == before_marks
    run("reopen", "wait-scan wait-thumbs dump:reopened.txt")
    assert (work / "reopened.txt").read_text() == before_marks

    run("review", """
        wait-scan key:o key:o key:o key:shift+o key:End key:5 wait-writes dump:ranked.txt
        key:cmd+i key:p wait-writes key:f key:f key:f key:f wait-thumbs dump:unflagged.txt
    """)
    ranked = (work / "ranked.txt").read_text().splitlines()
    assert ranked == ["49.jpg 5 None", *before_marks.splitlines()[:-1]]
    assert (work / "unflagged.txt").read_text().splitlines() == ["49.jpg 5 None"]
    run("resume", "wait-scan wait-thumbs dump:resumed.txt")
    assert (work / "resumed.txt").read_bytes() == (work / "unflagged.txt").read_bytes()

    run("advance", """
        wait-scan key:cmd+l key:Home key:shift+x open wait-render key:shift+u wait-render
        key:shift+x wait-render key:Escape wait-writes dump:advanced.txt
    """)
    advanced = (work / "advanced.txt").read_text().splitlines()
    assert advanced[:3] == ["49.jpg 5 Rejected", "00.jpg 0 None", "01.jpg 0 Rejected"]
    assert all(line.endswith(" 0 Picked") for line in advanced[3:])

    run("size", """
        wait-scan key:o wait-thumbs dump:largest.txt
        key:shift+o wait-thumbs dump:smallest.txt
    """)
    sizes = {path.name: path.stat().st_size for path in photos.glob("*.jpg")}
    assert len(set(sizes.values())) > 1
    for filename, direction in [("largest.txt", -1), ("smallest.txt", 1)]:
        by_size = sorted(advanced, key=lambda line: (direction * sizes[line.split()[0]], line))
        assert (work / filename).read_text().splitlines() == by_size
    run("size-again", "wait-scan wait-thumbs dump:size-again.txt")
    assert (work / "size-again.txt").read_bytes() == (work / "smallest.txt").read_bytes()


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Run without Python optimization so the checks are active")
    binary = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/debug/crema-app"
    with tempfile.TemporaryDirectory(dir=PATHS["TEMP"], prefix="crema-window-check-") as directory:
        check(binary, Path(directory))
    print("Window check passed")
