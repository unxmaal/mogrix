"""The Python writer and the Rust installer agree on a `.run` file.

The installer must be built first, with the project's toolchain:

    cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml

The tests make their own keys through bundle_for_test and openssl. They never
read the owner's key.
"""

import os
import subprocess
from pathlib import Path

import pytest

from mogrix.y2.bundle import bundle_for_test, make_run

ROOT = Path(__file__).resolve().parents[2]
INSTALLER = ROOT / "targets/y2/apphost/target/debug/mogrix-app"
APP_ID = "lbreakouthd"
VERSION = "1.2.4"
MANIFEST = {
    "id": APP_ID,
    "name": "LBreakoutHD",
    "version": VERSION,
    "arch": "x86_64",
    "exec": "bin/game",
}
STUB_LEN = 8192
MANIFEST_START = 8256
PAYLOAD_START = 16384


def run(*args, cwd=None, env=None):
    return subprocess.run(
        [str(arg) for arg in args],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
    )


def installer(root, key, *args, cwd=None, env=None):
    """Runs the installer with the test's folder and key, as the stub does."""
    return run(INSTALLER, "--root", root, "--key", key, *args, cwd=cwd, env=env)


def installed(root, key):
    """The lines of `list`, as (id, version, name)."""
    done = installer(root, key, "list")
    assert done.returncode == 0, done.stderr
    return [tuple(line.split("\t")) for line in done.stdout.splitlines()]


def make_wrapper(folder, root, key):
    """A `mogrix-app` that adds --root and --key, to put on PATH."""
    folder.mkdir(parents=True, exist_ok=True)
    script = folder / "mogrix-app"
    script.write_text(
        f"#!/bin/sh\nexec '{INSTALLER}' --root '{root}' --key '{key}' \"$@\"\n"
    )
    script.chmod(0o755)
    return folder


def snapshot(folder, skip=()):
    """Every name below `folder`: folders, and bytes and execute bit of files.

    Links are followed, so a stored copy of a link compares equal to the link.
    """
    found = {}
    for path in folder.rglob("*"):
        name = path.relative_to(folder).as_posix()
        if name in skip:
            continue
        if path.is_dir():
            found[name] = "folder"
        else:
            found[name] = (path.read_bytes(), os.stat(path).st_mode & 0o111 != 0)
    return found


def positions(data):
    """The first and the last byte of each section of a `.run` file."""
    text_end = MANIFEST_START + len(data[MANIFEST_START:PAYLOAD_START].rstrip(b"\n"))
    return {
        "signature": (STUB_LEN, MANIFEST_START - 1),
        "manifest": (MANIFEST_START, text_end - 1),  # the closing brace is last
        "padding": (text_end, PAYLOAD_START - 1),  # newlines, to the end of the section
        "payload": (PAYLOAD_START, len(data) - 1),
    }


def assert_refused(done, root, key):
    assert done.returncode == 1, done.stdout + done.stderr
    lines = done.stderr.splitlines()
    assert len(lines) == 1 and lines[0].startswith("mogrix-app: "), done.stderr
    assert APP_ID not in [app[0] for app in installed(root, key)]


def test_run_installs_through_its_own_stub(tmp_path):
    made = bundle_for_test(tmp_path)
    root = tmp_path / "apps"
    bin_dir = make_wrapper(tmp_path / "bin", root, made.public_key)
    # A working folder with a space, and a relative path with a space in it.
    work = tmp_path / "work folder"
    work.mkdir()
    downloads = tmp_path / "down loads"
    downloads.mkdir()
    (downloads / "game.run").write_bytes(made.run.read_bytes())
    relative = os.path.relpath(downloads / "game.run", work)
    assert " " in relative
    env = {**os.environ, "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}"}

    done = run("sh", relative, cwd=work, env=env)
    assert done.returncode == 0, done.stdout + done.stderr

    app = root / APP_ID
    release = f"{VERSION}-{made.result.build}"
    assert os.readlink(app / "current") == release
    installed_tree = snapshot(app / release, skip={"app.json"})
    assert installed_tree == snapshot(made.staged)
    assert (app / release / "app.json").is_file()

    listed = run("mogrix-app", "list", env=env)
    assert listed.returncode == 0, listed.stderr
    assert listed.stdout == f"{APP_ID}\t{VERSION}\tLBreakoutHD\n"

    game = run(app / "current" / MANIFEST["exec"])
    assert game.returncode == 0, game.stderr
    assert game.stdout == "game started\n"


@pytest.mark.parametrize("section", ["signature", "manifest", "padding", "payload"])
@pytest.mark.parametrize("edge", [0, 1], ids=["first", "last"])
def test_changed_byte_is_refused(section, edge, tmp_path):
    made = bundle_for_test(tmp_path)
    data = made.run.read_bytes()
    where = positions(data)[section][edge]
    changed = bytearray(data)
    changed[where] ^= 0x01
    path = tmp_path / "changed.run"
    path.write_bytes(bytes(changed))
    root = tmp_path / "apps"

    done = installer(root, made.public_key, "install", path)

    assert_refused(done, root, made.public_key)


def test_changed_stub_byte_installs_when_given_directly(tmp_path):
    # The stub is not signed, and the installer never reads it: bytes 0 to 8191
    # are not checked by `Bundle::open`. This byte is padding, so the script
    # still works. Installing the file directly is fine, because every byte the
    # installer uses is covered by the signature.
    made = bundle_for_test(tmp_path)
    data = made.run.read_bytes()
    assert data[STUB_LEN - 1 : STUB_LEN] == b"\n"
    changed = bytearray(data)
    changed[STUB_LEN - 1] = ord(" ")
    path = tmp_path / "changed.run"
    path.write_bytes(bytes(changed))
    root = tmp_path / "apps"

    done = installer(root, made.public_key, "install", path)

    assert done.returncode == 0, done.stderr
    assert installed(root, made.public_key)[0][0] == APP_ID


@pytest.mark.parametrize("change", ["cut short", "extra byte"])
def test_wrong_length_is_refused(change, tmp_path):
    made = bundle_for_test(tmp_path)
    data = made.run.read_bytes()
    damaged = data[:-1] if change == "cut short" else data + b"\n"
    path = tmp_path / "damaged.run"
    path.write_bytes(damaged)
    root = tmp_path / "apps"

    done = installer(root, made.public_key, "install", path)

    assert_refused(done, root, made.public_key)


def test_bundle_signed_with_another_key_is_refused(tmp_path):
    made = bundle_for_test(tmp_path)
    other_key = tmp_path / "other-private.pem"
    done = run("openssl", "genpkey", "-algorithm", "ed25519", "-out", other_key)
    assert done.returncode == 0, done.stderr
    other = make_run(made.staged, MANIFEST, other_key, tmp_path / "other.run")
    root = tmp_path / "apps"

    done = installer(root, made.public_key, "install", other.path)

    assert_refused(done, root, made.public_key)


def test_same_file_installs_twice(tmp_path):
    made = bundle_for_test(tmp_path)
    root = tmp_path / "apps"

    for _ in range(2):
        done = installer(root, made.public_key, "install", made.run)
        assert done.returncode == 0, done.stderr

    assert os.readlink(root / APP_ID / "current") == f"{VERSION}-{made.result.build}"
    assert [app[0] for app in installed(root, made.public_key)] == [APP_ID]


def test_update_keeps_the_previous_release(tmp_path):
    made = bundle_for_test(tmp_path)
    update = make_run(
        made.staged,
        {**MANIFEST, "version": "1.2.5"},
        made.private_key,
        tmp_path / "update.run",
    )
    root = tmp_path / "apps"

    for path in (made.run, update.path):
        done = installer(root, made.public_key, "install", path)
        assert done.returncode == 0, done.stderr

    app = root / APP_ID
    assert os.readlink(app / "current") == f"1.2.5-{update.build}"
    releases = sorted(
        entry.name
        for entry in app.iterdir()
        if entry.is_dir() and not entry.is_symlink()
    )
    assert releases == sorted(
        [f"{VERSION}-{made.result.build}", f"1.2.5-{update.build}"]
    )
