"""Keep test output outside the photo folders, including through aliases."""

import os
from pathlib import Path
import sys


FIXTURES = Path(__file__).resolve().parent.parent / "fixtures"
RAW = Path(os.environ.get("CREMA_TEST_PHOTOS") or FIXTURES / "raw").resolve()


def checked(path):
    dest = Path(path).resolve()
    for source in (FIXTURES, FIXTURES / "raw", FIXTURES / "heic", RAW):
        if dest.is_relative_to(source.resolve()) or (
            source.exists()
            and any(p.exists() and p.samefile(source) for p in (dest, *dest.parents))
        ):
            sys.exit(f"Keep test output outside fixtures and test photos: {dest}")
    return dest


# tempfile probes its fallback directories by writing to them. Pass this one explicitly.
TEMP = checked(os.environ.get("TMPDIR") or "/tmp")
os.environ["TMPDIR"] = str(TEMP)

if __name__ == "__main__":
    for path in filter(None, sys.argv[1:]):
        checked(path)
        # mkdir -p creates missing components even if a later ".." leaves them.
        if ".." in Path(path).parts:
            for parent in reversed(Path(path).parents):
                if not parent.exists():
                    checked(parent)
