#!/usr/bin/env python3
"""Exercise Auto, undo, saved edits, thumbnails, and exports in the real window."""

import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parent.parent
RAW = Path(os.environ.get("CREMA_TEST_PHOTOS") or ROOT / "fixtures/raw").resolve()


def run(args, log, env=None, timeout=300, cwd=ROOT):
    with log.open("w") as stream:
        subprocess.run(
            [str(arg) for arg in args],
            cwd=cwd,
            env=env,
            stdout=stream,
            stderr=subprocess.STDOUT,
            timeout=timeout,
            check=True,
        )


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(256 * 1024), b""):
            checksum.update(chunk)
    return checksum.hexdigest()


def check_case(name, work):
    source = RAW / name
    original = digest(source)
    case = work / source.stem
    photos = case / "photos"
    photos.mkdir(parents=True)
    photo = photos / name
    shutil.copy2(source, photo)
    initial = photo.with_suffix(".xmp")
    # A lone JPEG reads the legacy name and saves to the full filename.
    sidecar = photos / f"{name}.xmp" if photo.suffix.lower() == ".jpg" else initial
    foreign = 'review:Keep="written-by-another-app"'
    initial.write_text(
        '<x:xmpmeta xmlns:x="adobe:ns:meta/">'
        '<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">'
        '<rdf:Description xmlns:review="urn:crema:auto-check" '
        'xmlns:xmp="http://ns.adobe.com/xap/1.0/" '
        f'xmp:Rating="4" {foreign}/></rdf:RDF></x:xmpmeta>'
    )
    initial_bytes = initial.read_bytes()
    cli = ROOT / "target" / "release" / "crema"
    app = ROOT / "target" / "release" / "crema-app"
    run(
        [cli, "render", photo, "--out", case / "baseline.png", "--long-edge", "512"],
        case / "baseline.log",
    )
    env = os.environ.copy()
    env.setdefault("XAUTHORITY", str(Path.home() / ".Xauthority"))
    env.update(
        HOME=str(case),
        CREMA_CONFIG_DIR=str(case / "config"),
        CREMA_CACHE_DIR=str(case / "cache"),
        CREMA_DATA_DIR=str(case / "data"),
        CREMA_WINDOW="1280x860",
        CREMA_SCREENSHOT=str(case / "auto.png"),
    )
    export = (
        "export:open export:folder=~/exports export:format=png "
        "export:size=512 export:metadata=strip export:after=none "
    )
    env["CREMA_SCRIPT"] = (
        "wait-scan key:Home wait-thumbs thumb:thumb-before.png open wait-render "
        "shot:before.png auto wait-auto wait-writes "
        f"shot:adjusted.png {export}export:name=adjusted export:start wait-export "
        "key:Escape key:cmd+z wait-render wait-writes "
        f"{export}export:name=undo export:start wait-export key:Escape "
        "key:shift+cmd+z wait-render wait-writes "
        f"{export}export:name=redo export:start wait-export key:Escape "
        "key:Escape wait-thumbs thumb:thumb-auto.png open wait-render"
    )
    run([app, photos], case / "window.log", env, cwd=case)
    run(
        [cli, "render", photo, "--out", case / "saved.png", "--long-edge", "512"],
        case / "saved.log",
    )
    adjusted = (case / "exports" / "adjusted.png").read_bytes()
    assert adjusted == (case / "saved.png").read_bytes(), "saved export differs"
    assert adjusted == (case / "exports" / "redo.png").read_bytes(), "redo differs"
    baseline = (case / "baseline.png").read_bytes()
    assert baseline == (case / "exports" / "undo.png").read_bytes(), "undo differs"
    assert baseline != adjusted, "Auto did not change the rendered photo"
    assert (case / "thumb-before.png").read_bytes() != (case / "thumb-auto.png").read_bytes(), (
        "Auto did not reach the thumbnail"
    )
    text = sidecar.read_text()
    assert "crema:Edits=" in text, "Auto did not save its edits"
    assert foreign in text, "Auto removed another app's sidecar field"
    assert 'xmp:Rating="4"' in text, "Auto changed the rating"
    saved_sidecar = sidecar.read_bytes()
    env["CREMA_SCREENSHOT"] = str(case / "reopened.png")
    env["CREMA_SCRIPT"] = "wait-scan key:Home wait-thumbs open wait-render auto wait-auto wait-writes"
    run([app, photos], case / "reopen.log", env, cwd=case)
    assert sidecar.read_bytes() == saved_sidecar, "repeated Auto changed saved edits"
    if initial != sidecar:
        assert initial.read_bytes() == initial_bytes, "Auto changed the legacy sidecar"
    assert digest(source) == original, "original photo changed"
    assert digest(photo) == original, "working photo changed"
    print(f"PASS {name}, undo, redo, reopen, stable repeat, thumbnail, export bytes, original, XMP")


def main():
    work = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else None
    if work is not None:
        if work.is_relative_to((ROOT / "fixtures").resolve()) or work.is_relative_to(RAW):
            raise ValueError("the artifact directory must be outside fixtures and test photos")
        work.mkdir(mode=0o700)
    else:
        work = Path(tempfile.mkdtemp(prefix="crema-auto-check-")).resolve()
    print(f"Auto check artifacts in {work}", flush=True)
    run(
        ["cargo", "build", "--release", "-p", "crema-app", "-p", "crema-cli"],
        work / "build.log",
        timeout=900,
    )
    for name in ["P8020007.ORF", "IMG_4002.JPG"]:
        check_case(name, work)


if __name__ == "__main__":
    main()
