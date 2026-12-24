"""A changed app must have a new version.

    uv run python tools/y2/check_versions.py OLD_FOLDER NEW_FOLDER

The player does not offer a waiting file of the version that is installed. So
two .run files with the same id and version but another build are an error: run
this before an image folder is sealed.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

# <id>-<version>-<build>.run. Ids and versions can both hold "-", so all
# before the build is compared as one text.
_NAME = re.compile(r"(.+)-([0-9a-f]{8})\.(?i:run)")


class VersionError(Exception):
    """A folder cannot be compared."""


def builds(folder: str) -> dict[str, set[str]]:
    """The builds of each id and version that a folder's .run files have."""
    found: dict[str, set[str]] = {}
    try:
        paths = sorted(Path(folder).iterdir())
    except OSError as error:
        raise VersionError(f"cannot read {folder}: {error.strerror}") from None
    for path in paths:
        name = path.name
        if name.startswith(".") or not name.lower().endswith(".run"):
            continue
        parts = _NAME.fullmatch(name)
        if not parts:
            raise VersionError(f"{path}: not <id>-<version>-<build>.run")
        found.setdefault(parts[1], set()).add(parts[2])
    if not found:
        raise VersionError(f"no .run file in {folder}")
    return found


def main(argv: list[str] | None = None) -> int:
    """Exit 0 when each changed app has a new version, else 1."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("old", metavar="OLD_FOLDER")
    parser.add_argument("new", metavar="NEW_FOLDER")
    args = parser.parse_args(argv)
    try:
        old, new = builds(args.old), builds(args.new)
    except VersionError as error:
        print(error)
        return 1
    status = 0
    for app in sorted(old.keys() & new.keys()):
        if len(old[app] | new[app]) > 1:
            print(
                f"{app}: build {', '.join(sorted(old[app]))} is now "
                f"{', '.join(sorted(new[app]))}; give it a new version"
            )
            status = 1
    return status


if __name__ == "__main__":
    sys.exit(main())
