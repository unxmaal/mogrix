"""LBreakoutHD finds its data through MOGRIX_APP_DIR, wherever it is put.

Build the game first: uv run mogrix y2 build lbreakouthd --target host
"""

from __future__ import annotations

import os
import shutil
import stat
import subprocess
from pathlib import Path

import pytest

from mogrix.y2.build import installed_files
from tests.y2.lbhelpers import (
    config_path,
    game_prefix,
    launch,
    quit_game,
    save_picture,
    start_level,
    wait_first_picture,
    wait_menu,
)

# Folder names for the copy: a long one with a space, and one that is longer
# than the fixed buffer of 512 bytes that upstream builds level paths in.
LONG = "with space/" + "/".join(["a-long-folder-name-of-forty-characters--"] * 5)
VERY_LONG = "/".join(["a-long-folder-name-of-forty-characters--"] * 14)


@pytest.fixture
def move(tmp_path):
    """Copy the app to a folder, and hide the data in the prefix meanwhile.

    `move(name)` gives the copy, under `tmp_path`.
    """
    prefix = game_prefix()
    data = prefix / "share" / "lbreakouthd"
    hidden = data.with_name("lbreakouthd.hidden-by-a-test")

    def move(name="moved"):
        app = tmp_path / name
        for folder in ("bin", "lib", "share/lbreakouthd"):
            shutil.copytree(prefix / folder, app / folder, symlinks=True)
        os.rename(data, hidden)
        return app

    try:
        yield move
    finally:
        if hidden.exists():
            os.rename(hidden, data)


def test_runs_from_a_moved_folder(move, tmp_path):
    with launch(tmp_path / "home", move()) as sim:
        wait_first_picture(sim, timeout=10)
        save_picture(sim, "L3", "moved-menu", wait_menu(sim))


def test_starts_a_level_from_a_moved_folder(move, tmp_path):
    app = move(LONG)
    assert len(str(app)) > 200
    with launch(tmp_path / "home", app) as sim:
        wait_menu(sim)
        level = start_level(sim)
        save_picture(sim, "L3", "moved-level", level)


def test_a_very_long_folder_path_is_not_cut_off(move, tmp_path):
    app = move(VERY_LONG)
    assert len(str(app)) > 512
    with launch(tmp_path / "home", app) as sim:
        wait_menu(sim)
        save_picture(sim, "L3", "very-long-path-level", start_level(sim))


def listing(folder: Path) -> dict:
    """Every path in the folder, with its size and time of change."""
    return {
        str(path.relative_to(folder)): (path.lstat().st_size, path.lstat().st_mtime_ns)
        for path in [folder, *folder.rglob("*")]
    }


def set_writable(folder: Path, writable: bool) -> None:
    for path in [folder, *folder.rglob("*")]:
        if not path.is_symlink():
            mode = stat.S_IMODE(path.stat().st_mode)
            path.chmod(mode | stat.S_IWUSR if writable else mode & ~0o222)


def test_writes_only_under_home(move, tmp_path):
    app = move()
    home = tmp_path / "home"
    try:
        set_writable(app, False)
        before = listing(app)
        with launch(home, app) as sim:
            wait_menu(sim)
            quit_game(sim)
        assert listing(app) == before
    finally:
        set_writable(app, True)
    assert config_path(home).is_file()
    assert (home / ".lbreakouthd" / "lbreakouthd.hscr").is_file()
    assert sorted(os.listdir(home)) == [".lbreakouthd", "app.log"]


@pytest.mark.parametrize("app_dir", [None, ""], ids=["unset", "empty"])
def test_refuses_to_start_without_the_app_folder(app_dir, tmp_path):
    prefix = game_prefix()
    env = {
        "HOME": str(tmp_path),
        "LD_LIBRARY_PATH": str(prefix / "lib"),
        # No player is there to talk to.
        "SDL_VIDEODRIVER": "dummy",
        "SDL_AUDIODRIVER": "dummy",
    }
    if app_dir is not None:
        env["MOGRIX_APP_DIR"] = app_dir
    try:
        done = subprocess.run(
            [prefix / "bin" / "lbreakouthd"], env=env, cwd=tmp_path,
            capture_output=True, text=True, timeout=10,
        )
    except subprocess.TimeoutExpired:
        pytest.fail("the game started all the same")
    assert done.returncode == 1, done.stderr
    (line,) = done.stderr.splitlines()
    assert "MOGRIX_APP_DIR" in line
    assert os.listdir(tmp_path) == []


def test_the_program_holds_no_data_path():
    prefix = game_prefix()
    program = (prefix / "bin" / "lbreakouthd").read_bytes()
    assert str(prefix).encode() not in program
    assert b"/nonexistent/lbreakouthd" not in program


def test_installs_only_the_program_its_data_and_licence():
    wanted = ("bin/", "share/lbreakouthd/", "share/licenses/lbreakouthd/")
    files = installed_files("lbreakouthd", "host")
    assert "bin/lbreakouthd" in files
    assert any(path.startswith("share/lbreakouthd/themes/") for path in files)
    assert [path for path in files if not path.startswith(wanted)] == []
