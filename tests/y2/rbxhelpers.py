"""Driving a Rockbox game under HostSim: what any of them needs.

Build the game and the installer first:
    uv run mogrix y2 build rockbox_<game> --target host
    cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml
"""

from __future__ import annotations

import re
import subprocess
import time
from pathlib import Path

import pytest

from mogrix.y2 import recipe as recipes
from mogrix.y2.bundle import bundle_app, bundle_for_test
from mogrix.y2.hostsim import BACK, SELECT, HostSim
from tests.y2.puzhelpers import same, turn, wait_for

INSTALLER = (
    Path(__file__).resolve().parents[2]
    / "targets/y2/apphost/target/debug/mogrix-app"
)
SHOTS = recipes.WORK / "shots" / "A13"

# Behind every menu, at the top left corner.
_MENU = bytes((28, 28, 52, 255))


# A message of the game: across the middle of the picture, a white edge and
# then its dark fill.
_MESSAGE = bytes((255, 255, 255, 255)) * 3 + bytes((32, 32, 64, 255)) * 10
_MIDDLE = slice(180 * 480 * 4, 181 * 480 * 4)


def message(frame: bytes) -> bool:
    """Whether a message such as "Game Over" is up."""
    return _MESSAGE in frame[_MIDDLE]


def close_at_message(sim: HostSim) -> None:
    """Close as soon as a message is up; nothing else is shown after it."""
    shown = wait_for(sim, "message", message, timeout=10)
    close(sim, "during the message")
    assert same(sim.latest_frame(), shown), "the message had gone already"


def built(game: str) -> recipes.Recipe:
    """The game's recipe, which must have been built."""
    one = recipes.load(f"rockbox_{game}")
    program = recipes.prefix_dir("host") / one.app.exec
    assert program.is_file(), f"build {one.name} first: {program} is missing"
    return one


def launch(game: str, home) -> HostSim:
    one = built(game)
    prefix = recipes.prefix_dir("host")
    return HostSim(
        [prefix / one.app.exec], home, env={"MOGRIX_APP_DIR": str(prefix)}
    )


def quick(sim: HostSim, code=SELECT) -> None:
    """Down and up at once, as the player sends a short press of Back."""
    sim.key(code, True)
    sim.key(code, False)


def in_menu(frame: bytes) -> bool:
    return frame[:4] == _MENU


def wait_menu(sim: HostSim, timeout=5.0) -> bytes:
    wait_for(sim, "menu", in_menu, timeout)
    return sim.wait_stable(quiet=0.3, timeout=5)


def back_stays(sim: HostSim) -> None:
    """Back in this menu leaves the program running, and the menu in use."""
    quick(sim, BACK)
    end = time.monotonic() + 2
    while time.monotonic() < end:
        assert sim.returncode is None, "the program left at Back"
        time.sleep(0.02)
    assert in_menu(sim.wait_stable(quiet=0.3, timeout=5)), "Back left the menu"
    turn(sim, 1)
    turn(sim, -1)


def draws_nothing(sim: HostSim, seconds=1.0) -> None:
    drawn = sim.frames
    with pytest.raises(TimeoutError):
        sim.wait_frame(seconds)
    assert sim.frames == drawn


def close(sim: HostSim, where: str) -> None:
    began = time.monotonic()
    assert sim.close() == 0, where
    assert time.monotonic() - began < 2, where


def hide_and_show(sim: HostSim) -> None:
    sim.visible(False)
    sim.wait_stable(quiet=0.3, timeout=5)
    draws_nothing(sim)
    sim.visible(True)


def hide_with_select_down(sim: HostSim, menu: bytes) -> None:
    """The release that hiding brings must not pick the item of a menu."""
    sim.key(SELECT, True)
    hide_and_show(sim)
    sim.key(SELECT, False)
    assert same(sim.wait_stable(quiet=0.5, timeout=5), menu)


def save_picture(sim: HostSim, name: str, frame=None, folder=SHOTS) -> None:
    folder.mkdir(parents=True, exist_ok=True)
    sim.save_png(folder / f"{name}.png", frame)


def wakeups(sim: HostSim) -> int:
    """The times that any thread of the program has gone to sleep."""
    return sum(
        int(re.search(r"^voluntary_ctxt_switches:\s+(\d+)", text, re.M)[1])
        for text in (
            path.read_text()
            for path in Path(f"/proc/{sim.pid}/task").glob("*/status")
        )
    )


def sleeps(sim: HostSim, where: str) -> None:
    sim.wait_stable(quiet=0.5, timeout=5)
    before = wakeups(sim)
    draws_nothing(sim, 2.0)
    assert wakeups(sim) - before <= 1, f"it wakes in {where}"


def busy(sim: HostSim) -> None:
    """The count does see a program that is awake: a game in play."""
    before = wakeups(sim)
    for _ in range(5):
        sim.wait_frame(2)
    assert wakeups(sim) - before >= 5


def bundle_installs_and_starts(
    tmp_path, monkeypatch, game: str, name: str, wait_start
) -> None:
    """Make the game's bundle, install it, and start what was installed.

    `wait_start(sim)` returns once the game shows its first picture.
    """
    one = built(game)
    assert INSTALLER.is_file(), f"build the installer first: {INSTALLER}"
    keys = bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    made = bundle_app(one.name, "host", say=lambda text: None)
    root = tmp_path / "apps"
    try:
        done = subprocess.run(
            [str(INSTALLER), "--root", str(root),
             "--key", str(keys.public_key), "install", str(made.path)],
            capture_output=True, text=True, timeout=60,
        )
    finally:
        made.path.unlink()  # signed with a key that is thrown away
    assert done.returncode == 0, done.stderr

    app = root / f"rockbox-{game}" / "current"
    assert f'"name":"{name}"' in (app / "app.json").read_text().replace(
        ": ", ":"
    )
    assert (app / f"share/rockbox-{game}/DejaVuSans-Bold.ttf").is_file()
    assert (app / f"licenses/rockbox_{game}/COPYING").is_file()
    assert (app / "licenses/dejavu_fonts/LICENSE").is_file()
    with HostSim([app / f"bin/rockbox-{game}"], tmp_path / "home") as sim:
        wait_start(sim)
        libraries = {
            line.split()[-1]
            for line in Path(f"/proc/{sim.pid}/maps").read_text().splitlines()
            if "libSDL2" in line
        }
        assert len(libraries) == 2, libraries
        inside = str(app.resolve())
        assert all(path.startswith(inside) for path in libraries), libraries
        close(sim, "installed")
