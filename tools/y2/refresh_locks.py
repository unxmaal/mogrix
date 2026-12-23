"""Point Y2Linux's pinned Alpine build tools at packages that still exist.

    uv run python tools/y2/refresh_locks.py /path/to/Y2Linux

Alpine deletes a package when a newer one replaces it, so a fresh clone of
Y2Linux stops building within weeks. Only the packages that are gone are
changed, and the result is committed, because Y2Linux refuses a dirty tree.
They are tools of the build: nothing of them is in the image. The new hashes
are those of what the mirror serves; Alpine's signatures are checked later,
when Y2Linux installs them with `apk add`.
"""

from __future__ import annotations

import hashlib
import io
import json
import subprocess
import sys
import tarfile
import urllib.error
import urllib.request
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

LOCKS = ("tools/build/inputs.lock.json", "tools/build/connectivity-host.lock.json")

#: Gives what is at a URL, or None if there is nothing.
Fetch = Callable[[str], bytes | None]


def fetch(url: str) -> bytes | None:
    try:
        with urllib.request.urlopen(url, timeout=120) as response:
            return response.read()
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return None
        raise


def _versions(index: bytes) -> dict[str, str]:
    with tarfile.open(fileobj=io.BytesIO(index), mode="r:gz") as tar:
        text = tar.extractfile("APKINDEX").read().decode()
    versions = {}
    for block in text.split("\n\n"):
        fields = dict(line.split(":", 1) for line in block.splitlines() if ":" in line)
        if "P" in fields:
            versions[fields["P"]] = fields["V"]
    return versions


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def refresh(locks: dict[str, dict], fetch: Fetch = fetch) -> list[str]:
    """Change the lock files' contents in place. Returns what was changed."""
    items = [item for lock in locks.values() for item in lock["apk_packages"]]
    with ThreadPoolExecutor(8) as pool:
        found = list(pool.map(fetch, [item["url"] for item in items]))
    indexes: dict[str, dict[str, str]] = {}
    new: dict[str, tuple[str, str]] = {}
    for item, data in zip(items, found):
        if data is not None:
            if _sha256(data) != item["sha256"]:
                raise ValueError(f"{item['url']} does not have the pinned hash")
            continue
        folder = item["url"].rsplit("/", 1)[0] + "/"
        package, version, release = item["name"].removesuffix(".apk").rsplit("-", 2)
        if folder not in indexes:
            index = fetch(folder + "APKINDEX.tar.gz")
            if index is None:
                raise ValueError(f"no package index in {folder}")
            indexes[folder] = _versions(index)
        current = indexes[folder].get(package)
        name = f"{package}-{current}.apk"
        data = fetch(folder + name) if current else None
        if data is None:
            raise ValueError(f"{package} is gone from {folder}")
        item.update(name=name, url=folder + name, sha256=_sha256(data))
        new[package] = (f"{version}-{release}", current)
    for lock in locks.values():
        if "installed_packages" in lock:
            lock["installed_packages"] = [
                f"{package}={new[package][1]}"
                if package in new and version == new[package][0] else f"{package}={version}"
                for package, version in (p.split("=", 1) for p in lock["installed_packages"])
            ]
        for package in lock.get("replace_packages", {}).keys() & new.keys():
            lock["replace_packages"][package] = new[package][1]
    return [f"{package} {old} -> {now}" for package, (old, now) in new.items()]


def refresh_tree(tree: Path, fetch: Fetch = fetch) -> list[str]:
    """Change and commit the lock files of a clone. Returns what was changed."""
    def git(*args: str) -> str:
        return subprocess.run(
            ["git", "-c", "user.name=mogrix", "-c", "user.email=mogrix@localhost", *args],
            cwd=tree, check=True, capture_output=True, text=True,
        ).stdout

    if git("status", "--porcelain"):
        raise ValueError(f"{tree} has uncommitted changes")
    locks = {name: json.loads((tree / name).read_text()) for name in LOCKS}
    changes = refresh(locks, fetch)
    if changes:
        for name, lock in locks.items():
            (tree / name).write_text(json.dumps(lock, indent=2) + "\n")
        git("commit", "-qam", "Current Alpine build tools\n\n" + "\n".join(changes))
    return changes


if __name__ == "__main__":
    print("\n".join(refresh_tree(Path(sys.argv[1]))) or "nothing to change")
