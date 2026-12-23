"""Alpine deletes a package when a newer one replaces it, and Y2Linux pins them."""

from __future__ import annotations

import hashlib
import io
import json
import subprocess
import tarfile

import pytest

from tools.y2.refresh_locks import LOCKS, refresh, refresh_tree

MAIN = "https://alpine.test/v3.24/main/x86_64/"


def index(**versions) -> bytes:
    text = "".join(f"C:Q1x\nP:{p}\nV:{v}\nA:x86_64\n\n" for p, v in versions.items())
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w:gz") as tar:
        info = tarfile.TarInfo("APKINDEX")
        info.size = len(text)
        tar.addfile(info, io.BytesIO(text.encode()))
    return out.getvalue()


def item(name, data=b"old"):
    return {"name": name, "url": MAIN + name, "sha256": hashlib.sha256(data).hexdigest()}


@pytest.fixture
def web():
    """What is on the mirror: libffi and openssl-dev have moved on."""
    return {
        MAIN + "xz-libs-5.8.4-r0.apk": b"old",
        MAIN + "libffi-3.8.3-r0.apk": b"new libffi",
        MAIN + "openssl-dev-3.5.10-r0.apk": b"new openssl",
        MAIN + "APKINDEX.tar.gz": index(
            **{"xz-libs": "5.8.5-r0", "libffi": "3.8.3-r0", "openssl-dev": "3.5.10-r0"}
        ),
    }


@pytest.fixture
def locks():
    return {
        LOCKS[0]: {
            "base_archives": [],
            "apk_packages": [item("libffi-3.8.1-r0.apk"), item("xz-libs-5.8.4-r0.apk")],
            "installed_packages": ["libffi=3.8.1-r0", "musl=1.2.6-r3", "xz-libs=5.8.4-r0"],
        },
        LOCKS[1]: {
            "apk_packages": [item("openssl-dev-3.5.9-r1.apk")],
            "replace_packages": {"openssl-dev": "3.5.9-r1"},
        },
    }


def test_a_package_that_is_gone_gets_the_current_one(web, locks):
    changes = refresh(locks, web.get)
    assert changes == ["libffi 3.8.1-r0 -> 3.8.3-r0", "openssl-dev 3.5.9-r1 -> 3.5.10-r0"]
    first, second = locks[LOCKS[0]], locks[LOCKS[1]]
    assert first["apk_packages"][0] == item("libffi-3.8.3-r0.apk", b"new libffi")
    assert "libffi=3.8.3-r0" in first["installed_packages"]
    assert "libffi=3.8.1-r0" not in first["installed_packages"]
    assert second["apk_packages"] == [item("openssl-dev-3.5.10-r0.apk", b"new openssl")]
    assert second["replace_packages"] == {"openssl-dev": "3.5.10-r0"}


def test_a_package_that_is_still_there_is_kept_though_a_newer_one_exists(web, locks):
    refresh(locks, web.get)
    first = locks[LOCKS[0]]
    assert first["apk_packages"][1] == item("xz-libs-5.8.4-r0.apk")
    assert first["installed_packages"][1:] == ["musl=1.2.6-r3", "xz-libs=5.8.4-r0"]


def test_a_file_that_is_there_with_another_hash_is_refused(web, locks):
    web[MAIN + "xz-libs-5.8.4-r0.apk"] = b"tampered"
    with pytest.raises(ValueError, match="xz-libs-5.8.4-r0.apk"):
        refresh(locks, web.get)


def test_a_package_that_alpine_dropped_is_named(web, locks):
    web[MAIN + "APKINDEX.tar.gz"] = index(**{"openssl-dev": "3.5.10-r0"})
    with pytest.raises(ValueError, match="libffi"):
        refresh(locks, web.get)


@pytest.fixture
def tree(tmp_path, locks):
    for name, lock in locks.items():
        path = tmp_path / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(lock, indent=2) + "\n")
    git(tmp_path, "init", "-q")
    git(tmp_path, "add", ".")
    git(tmp_path, "commit", "-qm", "start")
    return tmp_path


def git(tree, *args):
    return subprocess.run(
        ["git", "-c", "user.name=t", "-c", "user.email=t@example.com", *args],
        cwd=tree, check=True, capture_output=True, text=True,
    ).stdout


def test_the_tree_is_committed_and_clean(web, tree):
    assert len(refresh_tree(tree, web.get)) == 2
    assert git(tree, "status", "--short") == ""
    assert git(tree, "diff", "--name-only", "HEAD~1").split() == sorted(LOCKS)
    assert "libffi-3.8.3-r0.apk" in (tree / LOCKS[0]).read_text()
    # Nothing left to do: no second commit.
    assert refresh_tree(tree, web.get) == []
    assert git(tree, "rev-list", "--count", "HEAD").strip() == "2"


def test_a_dirty_tree_is_refused(web, tree):
    (tree / "work").write_text("mine")
    with pytest.raises(ValueError, match="uncommitted"):
        refresh_tree(tree, web.get)
