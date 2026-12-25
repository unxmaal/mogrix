"""The player does not offer a waiting file of the version that is installed."""

from __future__ import annotations

import pytest

from mogrix.y2 import recipe as recipes
from tools.y2.check_versions import main

ROCKBOX = ("chopper", "invadrox", "rockblox", "bubbles", "jewels", "metronome")


def folder(path, *names):
    path.mkdir()
    for name in names:
        (path / name).write_bytes(b"")
    return str(path)


def test_same_version_with_another_build_is_refused(tmp_path, capsys):
    old = folder(
        tmp_path / "old",
        "rockbox-chopper-0.1.0-8e6f7304.run",
        "puzzles-20261129.8291b01-4283ab56.run",
        "a-b-1.0-rc-1-11111111.RUN",
        "lbreakouthd-1.2.4-f5bd3929.run",
    )
    new = folder(
        tmp_path / "new",
        "rockbox-chopper-0.1.0-41b39a08.run",
        "puzzles-20261129.8291b01-00000000.run",
        "a-b-1.0-rc-1-22222222.run",
        "lbreakouthd-1.2.4-f5bd3929.run",
    )
    assert main([old, new]) == 1
    lines = capsys.readouterr().out.splitlines()
    assert len(lines) == 3, lines
    for line, parts in zip(sorted(lines), (
        ("a-b-1.0-rc-1", "11111111", "22222222"),
        ("puzzles-20261129.8291b01", "4283ab56", "00000000"),
        ("rockbox-chopper-0.1.0", "8e6f7304", "41b39a08"),
    )):
        assert all(part in line for part in parts), line


def test_same_file_again_is_fine(tmp_path, capsys):
    names = ("rockbox-chopper-0.1.0-8e6f7304.run", "a-1-0123abcd.run")
    old = folder(tmp_path / "old", *names)
    new = folder(tmp_path / "new", *names)
    assert main([old, new]) == 0
    assert capsys.readouterr().out == ""


def test_new_version_and_new_app_are_fine(tmp_path, capsys):
    old = folder(
        tmp_path / "old",
        "rockbox-chopper-0.1.0-8e6f7304.run",
        "gone-1.0-11111111.run",
        ".hidden.run",
        "notes.txt",
    )
    new = folder(
        tmp_path / "new",
        "rockbox-chopper-0.1.1-41b39a08.run",
        "spotify-0.1.0-5d07e172.run",
        "._gone-1.0-22222222.run",
        "SHA256SUMS",
    )
    assert main([old, new]) == 0
    assert capsys.readouterr().out == ""


@pytest.mark.parametrize("name", [
    "chopper.run",
    "12345678.run",
    "chopper-1.0-1234567.run",
    "chopper-1.0-123456789.run",
    "chopper-1.0-1234567g.run",
    "Chopper.RUN",
])
def test_a_name_it_cannot_read_is_refused(tmp_path, capsys, name):
    good = folder(tmp_path / "good", "a-1-0123abcd.run")
    bad = folder(tmp_path / "bad", "a-1-0123abcd.run", name)
    for pair in ([good, bad], [bad, good]):
        assert main(pair) == 1
        assert name in capsys.readouterr().out
    # Nor may a wrong path pass: no folder, or one with no app in it.
    empty = folder(tmp_path / "empty", "notes.txt", ".a-1-0123abcd.run")
    for wrong in (empty, str(tmp_path / "missing"), f"{good}/a-1-0123abcd.run"):
        for pair in ([good, wrong], [wrong, good]):
            assert main(pair) == 1
            assert wrong in capsys.readouterr().out


@pytest.mark.parametrize("game", ROCKBOX)
def test_rockbox_is_newer_than_image_d(game):
    version = recipes.load(f"rockbox_{game}").version
    assert tuple(map(int, version.split("."))) > (0, 1, 0), version


@pytest.mark.parametrize("name, parts", [
    ("spotify", (0, 1, 0)),
    ("lbreakouthd", (1, 2, 4)),
])
def test_changed_apps_are_newer_than_image_f(name, parts):
    version = recipes.load(name).version
    assert tuple(map(int, version.replace("-", ".").split("."))) > parts, version
