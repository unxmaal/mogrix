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
from pathlib import Path

import pytest

from mogrix.y2.hostsim import BACK, SELECT, HostSim
from tests.y2.puzhelpers import changed, same, turn, wait_for, wait_picture
from tests.y2.rbxhelpers import (
    back_stays,
    bundle_installs_and_starts,
    busy,
    close,
    close_at_message,
    draws_nothing,
    hide_and_show,
    hide_with_select_down,
    in_menu,
    launch,
    quick,
    save_picture,
    sleeps,
    wait_menu,
)

NAMES = {"chopper": "Chopper", "invadrox": "Invadrox"}
both = pytest.mark.parametrize("game", list(NAMES))

_ROW = 480 * 4
# The helicopter's body, in the older and the newer colours.
_BODIES = (bytes((49, 48, 206, 255)), bytes((66, 89, 255, 255)))
_WHITE = bytes((255, 255, 255, 255))


# ---- Chopper ----


def chopper_y(frame: bytes) -> int | None:
    """The top row of the helicopter, if it is on the picture."""
    if in_menu(frame):
        return None
    found = []
    for body in _BODIES:
        at = frame.find(body)
        while at >= 0 and at % 4:
            at = frame.find(body, at + 1)
        if at >= 0:
            found.append(at // _ROW)
    return min(found, default=None)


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


def shot_widths(frame: bytes, ship: int) -> set[int]:
    """How wide the shot above the ship is, in each row that it fills."""

    def white(x, y):
        return frame[y * _ROW + x * 4 : y * _ROW + x * 4 + 4] == _WHITE

    rows = range(230, 300)
    left = min(
        x for y in rows for x in range(ship + 14, ship + 20) if white(x, y)
    )
    widths = set()
    for y in rows:
        if white(left, y):
            assert not white(left - 1, y), "not the left edge of the shot"
            width = 1
            while white(left + width, y):
                width += 1
            widths.add(width)
    return widths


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

    # A run that is closed at once does not beat this, so it must be kept.
    best = "highscore: 40000\n"
    saved.write_text(best)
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
    bundle_installs_and_starts(
        tmp_path, monkeypatch, game, NAMES[game],
        wait_picture if game == "chopper" else wait_ship,
    )


def _back_chopper(home):
    with launch("chopper", home) as sim:
        wait_menu(sim)
        back_stays(sim)
        quick(sim)  # Start New Game, still
        wait_chopper(sim)
        close(sim, "after Back in the first menu")


def _back_invadrox(home):
    with launch("invadrox", home) as sim:
        wait_ship(sim)
        # Nothing is done until the aliens have won, which has taken from half
        # a minute to two.
        save_picture(sim, "invadrox-over", wait_menu(sim, timeout=240))
        back_stays(sim)
        quick(sim)  # Play Again
        wait_ship(sim, "next game")
        close(sim, "in the next game")


@both
def test_back_never_leaves_a_menu(tmp_path, game):
    {"chopper": _back_chopper, "invadrox": _back_invadrox}[game](
        tmp_path / "home"
    )


def test_a_run_that_is_left_counts(tmp_path):
    home = tmp_path / "home"
    home.mkdir()
    saved = home / "chopper.cfg"
    saved.write_text("highscore: 1\n")
    with launch("chopper", home) as sim:
        start = start_chopper(sim)
        # Each picture of the fall is a point or so further along.
        wait_chopper(sim, "fall", lambda y: y >= start + 32)
        close(sim, "in play")
    found = re.fullmatch(r"highscore: (\d+)\n", saved.read_text())
    assert found and int(found[1]) > 1, saved.read_text()


def test_closing_at_game_over_keeps_the_score(tmp_path):
    home = tmp_path / "home"
    home.mkdir()
    saved = home / "chopper.cfg"
    saved.write_text("highscore: 1\n")
    with launch("chopper", home) as sim:
        start = start_chopper(sim)
        # It falls only once "Get Ready!" has gone; the next is "Game Over".
        wait_chopper(sim, "fall", lambda y: y >= start + 16)
        close_at_message(sim)
    found = re.fullmatch(r"highscore: (\d+)\n", saved.read_text())
    assert found and int(found[1]) > 1, saved.read_text()
    best = saved.read_text()

    with launch("chopper", home) as sim:
        wait_menu(sim)
        close(sim, "in the first menu")
    assert saved.read_text() == best


def test_the_shot_is_two_wide(tmp_path):
    with launch("invadrox", tmp_path / "home") as sim:
        wait_ship(sim)
        ship = wheel_ship(sim, GAP)
        assert not shot(sim.latest_frame(), ship)
        quick(sim)
        frame = wait_for(sim, "shot", lambda f: shot(f, ship))
        save_picture(sim, "invadrox-shot", frame)
        # Two of the game's own pixels, each two of the screen's.
        assert shot_widths(frame, ship) == {4}
        close(sim, "in play")
