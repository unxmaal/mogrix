"""Chopper and Invadrox, two Rockbox games, in the pretend player.

Build them and the installer first:
    uv run mogrix y2 build rockbox_chopper --target host
    uv run mogrix y2 build rockbox_invadrox --target host
    cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml

The games are not ours to change, and their random numbers are seeded by the
clock: nothing here depends on what they give. Chopper is played on its
Steep level, which has no blocks, and its first ground is always gentle.
What a game is doing is read from its picture: the helicopter or the ship, and
the colour behind a menu.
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
from tests.y2.puzhelpers import changed, same, turn, wait_for, wait_picture

INSTALLER = (
    Path(__file__).resolve().parents[2]
    / "targets/y2/apphost/target/debug/mogrix-app"
)
SHOTS = recipes.WORK / "shots" / "A9"
NAMES = {"chopper": "Chopper", "invadrox": "Invadrox"}
both = pytest.mark.parametrize("game", list(NAMES))

_ROW = 480 * 4
# Behind every menu, at the top left corner.
_MENU = bytes((28, 28, 52, 255))
# The helicopter's body.
_BLUE = bytes((49, 48, 206, 255))
_WHITE = bytes((255, 255, 255, 255))


# ---- any game ----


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


def save_picture(sim: HostSim, name: str, frame=None) -> None:
    SHOTS.mkdir(parents=True, exist_ok=True)
    sim.save_png(SHOTS / f"{name}.png", frame)


# ---- Chopper ----


def chopper_y(frame: bytes) -> int | None:
    """The top row of the helicopter, if it is on the picture."""
    if in_menu(frame):
        return None
    at = frame.find(_BLUE)
    while at >= 0 and at % 4:
        at = frame.find(_BLUE, at + 1)
    return None if at < 0 else at // _ROW


def wait_chopper(sim: HostSim, what="helicopter", ready=lambda y: True):
    """The helicopter's row, once it is there and `ready(row)`."""
    frame = wait_for(
        sim, what,
        lambda f: chopper_y(f) is not None and ready(chopper_y(f)),
    )
    return chopper_y(frame)


def start_chopper(sim: HostSim) -> int:
    """From the first menu, choose Steep and start. The row it starts in."""
    wait_menu(sim)
    turn(sim, 1)  # Level
    changed(sim, lambda: quick(sim), "levels")
    turn(sim, 1)  # Steep
    changed(sim, lambda: quick(sim), "first menu again")
    turn(sim, -1)  # Start New Game
    quick(sim)
    return wait_chopper(sim)


# ---- Invadrox ----

# Clicks from the left limit, where the ship starts: to where it is under the
# first shield, and to where its shots pass between the first two.
SHIELDED, GAP = 5, 10


def ship_x(frame: bytes) -> int | None:
    """The left edge of the ship, if it is on the picture."""
    if in_menu(frame):
        return None
    row = frame[316 * _ROW : 317 * _ROW]
    for x in range(480):
        red, green, blue = row[x * 4 : x * 4 + 3]
        if green > 200 and red < 100 and blue < 100:
            return x
    return None


def wait_ship(sim: HostSim, what="ship", ready=lambda x: True) -> int:
    frame = wait_for(
        sim, what, lambda f: ship_x(f) is not None and ready(ship_x(f))
    )
    return ship_x(frame)


def wheel_ship(sim: HostSim, clicks: int) -> int:
    """Turn the wheel; the ship moves 8 pixels of the screen for a click."""
    start = wait_ship(sim)
    sim.wheel(clicks)
    return wait_ship(sim, "move of the ship", lambda x: x == start + 8 * clicks)


def score(frame: bytes) -> bytes:
    """The digits of the score, as they look."""
    return b"".join(
        frame[y * _ROW + 112 * 4 : y * _ROW + 184 * 4] for y in range(2, 22)
    )


def shot(frame: bytes, ship: int) -> bool:
    """Whether something white is flying above the middle of the ship."""
    return any(
        frame[y * _ROW + x * 4 : y * _ROW + x * 4 + 4] == _WHITE
        for y in range(230, 300)
        for x in range(ship + 14, ship + 20)
    )


def make_score(sim: HostSim) -> bytes:
    """From a gap between the shields, fire until something is hit."""
    wait_ship(sim)
    none = score(sim.latest_frame())
    assert _WHITE in none, "the score is not on the picture"
    wheel_ship(sim, GAP)
    sim.key(SELECT, True)
    frame = wait_for(
        sim, "score",
        lambda f: not in_menu(f) and _WHITE in score(f) and score(f) != none,
        timeout=10,
    )
    sim.key(SELECT, False)
    return frame


# ---- the tests ----


def _opens_and_plays_chopper(home):
    with launch("chopper", home) as sim:
        save_picture(sim, "chopper-menu", wait_menu(sim))
        start = start_chopper(sim)
        fallen = wait_chopper(sim, "fall", lambda y: y >= start + 16)
        sim.key(SELECT, True)
        risen = wait_chopper(sim, "rise", lambda y: y <= fallen - 12)
        sim.key(SELECT, False)
        wait_chopper(sim, "fall again", lambda y: y >= risen + 12)
        save_picture(sim, "chopper-play")
        close(sim, "in play")


def _opens_and_plays_invadrox(home):
    with launch("invadrox", home) as sim:
        start = wait_ship(sim)
        assert wheel_ship(sim, 1) == start + 8
        assert wheel_ship(sim, -1) == start  # its left limit
        ship = wheel_ship(sim, GAP)
        assert not shot(sim.latest_frame(), ship)
        quick(sim)
        wait_for(sim, "shot", lambda f: shot(f, ship))
        wheel_ship(sim, -GAP)
        save_picture(sim, "invadrox-play", make_score(sim))
        close(sim, "in play")


@both
def test_opens_and_plays(tmp_path, game):
    {"chopper": _opens_and_plays_chopper,
     "invadrox": _opens_and_plays_invadrox}[game](tmp_path / "home")


def _pause_chopper(home):
    with launch("chopper", home) as sim:
        start = start_chopper(sim)
        row = wait_chopper(sim, "fall", lambda y: y >= start + 16)
        for code in (BACK, SELECT):  # Back again, or Resume Game
            quick(sim, BACK)
            save_picture(sim, "chopper-pause", wait_menu(sim))
            draws_nothing(sim)
            quick(sim, code)
            kept = wait_chopper(sim, "game again")
            assert kept >= row, "a new game, not the one that was paused"
            row = wait_chopper(sim, "fall", lambda y: y >= kept + 8)
        close(sim, "after resuming")


def _pause_invadrox(home):
    with launch("invadrox", home) as sim:
        wait_ship(sim)
        ship = wheel_ship(sim, SHIELDED)
        for code in (BACK, SELECT):
            quick(sim, BACK)
            save_picture(sim, "invadrox-pause", wait_menu(sim))
            draws_nothing(sim)
            quick(sim, code)
            assert wait_ship(sim, "game again") == ship
            first = sim.latest_frame()
            wait_for(sim, "aliens moving", lambda f: not same(f, first))
        close(sim, "after resuming")


@both
def test_back_pauses_and_resumes(tmp_path, game):
    {"chopper": _pause_chopper, "invadrox": _pause_invadrox}[game](
        tmp_path / "home"
    )


def _close_chopper(home):
    saved = home / "chopper.cfg"
    with launch("chopper", home) as sim:
        wait_menu(sim)
        quick(sim)
        wait_chopper(sim)
        # With nothing held it falls to the ground, and the menu comes back.
        wait_menu(sim, timeout=15)
        assert not saved.exists()
        close(sim, "after a game")
    best = saved.read_text()
    found = re.fullmatch(r"highscore: (\d+)\n", best)
    assert found and int(found[1]) > 0, best

    with launch("chopper", home) as sim:
        wait_menu(sim)
        close(sim, "in the first menu")
    assert saved.read_text() == best

    with launch("chopper", home) as sim:
        start_chopper(sim)
        close(sim, "in play")
    assert saved.read_text() == best


def _close_invadrox(home):
    saved = home / "invadrox.high"
    with launch("invadrox", home) as sim:
        make_score(sim)
        assert not saved.exists()
        close(sim, "in play")
    best = saved.read_text()
    found = re.fullmatch(r"(\d+):1:Invader\n", best)
    assert found and int(found[1]) > 0 and int(found[1]) % 10 == 0, best

    with launch("invadrox", home) as sim:
        wait_ship(sim)
        close(sim, "in play")
    assert saved.read_text() == best

    with launch("invadrox", home) as sim:
        wait_ship(sim)
        quick(sim, BACK)
        wait_menu(sim)
        close(sim, "in the menu")
    assert saved.read_text() == best


@both
def test_close_saves_the_score(tmp_path, game):
    {"chopper": _close_chopper, "invadrox": _close_invadrox}[game](
        tmp_path / "home"
    )


def _hidden_chopper(home):
    with launch("chopper", home) as sim:
        hide_with_select_down(sim, wait_menu(sim))  # the game does not start
        start = start_chopper(sim)
        row = wait_chopper(sim, "fall", lambda y: y >= start + 16)
        sim.key(SELECT, True)
        hide_and_show(sim)
        sim.key(SELECT, False)
        menu = wait_menu(sim)
        draws_nothing(sim)
        hide_with_select_down(sim, menu)
        quick(sim, BACK)
        kept = wait_chopper(sim, "game again")
        assert kept >= row - 12, "a new game, not the one that was hidden"
        close(sim, "after being hidden")

    with launch("chopper", home) as sim:
        start_chopper(sim)
        sim.visible(False)
        close(sim, "while hidden")


def _hidden_invadrox(home):
    with launch("invadrox", home) as sim:
        wait_ship(sim)
        ship = wheel_ship(sim, SHIELDED)
        hide_and_show(sim)
        menu = wait_menu(sim)
        draws_nothing(sim)
        hide_with_select_down(sim, menu)
        quick(sim, BACK)
        assert wait_ship(sim, "game again") == ship
        close(sim, "after being hidden")

    with launch("invadrox", home) as sim:
        wait_ship(sim)
        sim.visible(False)
        close(sim, "while hidden")


@both
def test_hidden_pauses_and_draws_nothing(tmp_path, game):
    {"chopper": _hidden_chopper, "invadrox": _hidden_invadrox}[game](
        tmp_path / "home"
    )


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


def _sleeps_chopper(home):
    with launch("chopper", home) as sim:
        wait_menu(sim)
        sleeps(sim, "the first menu")
        turn(sim, 1)
        changed(sim, lambda: quick(sim), "levels")
        sleeps(sim, "the levels")
        changed(sim, lambda: quick(sim, BACK), "first menu again")
        turn(sim, -1)
        quick(sim)
        wait_chopper(sim)
        busy(sim)
        quick(sim, BACK)
        wait_menu(sim)
        sleeps(sim, "the pause menu")
        close(sim, "in the pause menu")


def _sleeps_invadrox(home):
    with launch("invadrox", home) as sim:
        wait_ship(sim)
        busy(sim)
        quick(sim, BACK)
        wait_menu(sim)
        sleeps(sim, "the pause menu")
        turn(sim, 2)
        sleeps(sim, "the pause menu after the wheel")
        close(sim, "in the pause menu")


@both
def test_it_sleeps_in_menus(tmp_path, game):
    {"chopper": _sleeps_chopper, "invadrox": _sleeps_invadrox}[game](
        tmp_path / "home"
    )


@both
def test_the_bundle_installs_and_starts(tmp_path, monkeypatch, game):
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
    assert f'"name":"{NAMES[game]}"' in (app / "app.json").read_text().replace(
        ": ", ":"
    )
    assert (app / f"share/rockbox-{game}/DejaVuSans-Bold.ttf").is_file()
    assert (app / f"licenses/rockbox_{game}/COPYING").is_file()
    assert (app / "licenses/dejavu_fonts/LICENSE").is_file()
    with HostSim([app / f"bin/rockbox-{game}"], tmp_path / "home") as sim:
        wait_picture(sim) if game == "chopper" else wait_ship(sim)
        libraries = {
            line.split()[-1]
            for line in Path(f"/proc/{sim.pid}/maps").read_text().splitlines()
            if "libSDL2" in line
        }
        assert len(libraries) == 2, libraries
        inside = str(app.resolve())
        assert all(path.startswith(inside) for path in libraries), libraries
        close(sim, "installed")
