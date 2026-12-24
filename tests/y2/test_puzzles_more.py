"""Puzzles: the games that need no wheel rule of their own, the longer chooser
and what each game says about itself.

Build it first: uv run mogrix y2 build puzzles --target host
"""

from __future__ import annotations

import re
import time
from pathlib import Path

import pytest

from mogrix.y2.hostsim import BACK, SELECT
from tests.y2.puzhelpers import (
    GAMES,
    LIMIT,
    SIZE,
    UNDO,
    changed,
    current,
    held_mark,
    in_game,
    launch,
    menu,
    moves,
    same,
    saved_file,
    tap,
    turn,
    value,
    wait_for,
    wait_picture,
    wait_until,
)
from tests.y2.test_puzzles_look import rate

#: The games added after the first seven, in the chooser's order.
MORE = [
    ("dominosa", "Dominosa"), ("flip", "Flip"), ("galaxies", "Galaxies"),
    ("magnets", "Magnets"), ("map", "Map"), ("mosaic", "Mosaic"),
    ("palisade", "Palisade"), ("pearl", "Pearl"), ("range", "Range"),
    ("rect", "Rectangles"), ("signpost", "Signpost"), ("singles", "Singles"),
    ("slant", "Slant"), ("tents", "Tents"), ("tracks", "Train Tracks"),
    ("twiddle", "Twiddle"), ("unruly", "Unruly"),
]
OLD = len(GAMES)
# The helpers name a game by its place in this list, which they share.
GAMES.extend(MORE)

NAMES = [name for name, _ in MORE]
#: The item of a game's menu that says what to do.
HELP = 7

TAP, HOLD = "tap", "hold"
# For each game, on the board that seed 1 makes: what to do from where the
# cursor starts to make a move with a tap, and the move; then the same with a
# held Select, or None where a held Select makes none here. A number is that
# many clicks of the wheel.
ACTS = {
    "dominosa": (([1, TAP], "D0,1"), ([1, HOLD], "E0,1")),
    "flip": (([TAP], "M0,0"), ([HOLD], "M0,0")),
    "galaxies": (([3, TAP], "E4,1"), ([3, HOLD], "E4,1")),
    "magnets": (([TAP], "+0,0"), ([HOLD], ".0,0")),
    "map": (([8, TAP, 1, TAP], "3:2"), ([8, TAP, 1, HOLD], "p3:2")),
    "mosaic": (([TAP], "t0,0"), ([HOLD], "T0,0")),
    "palisade": (([1, TAP], "F1,0,8F0,0,2"), ([1, HOLD], "F1,0,128F0,0,32")),
    "pearl": (([TAP, 1, TAP], "F1,0,0;F4,1,0"), None),
    "range": (([1, TAP], "B,0,1"), ([1, HOLD], "W,0,1")),
    "rect": (([TAP, 1, TAP], "R0,0,2,1"), None),
    "signpost": (([TAP, 4, TAP], "L0,0-0,1"), ([4, HOLD, -4, HOLD], "L0,0-0,1")),
    "singles": (([TAP], "B0,0"), ([HOLD], "C0,0")),
    "slant": (([TAP], "\\0,0"), ([HOLD], "/0,0")),
    "tents": (([TAP], "T0,0"), ([HOLD], "N0,0")),
    "tracks": (([TAP], "TS0,0"), ([HOLD], "NS0,0")),
    "twiddle": (([TAP], "M0,0,1"), ([HOLD], "M0,0,-1")),
    "unruly": (([1, TAP], "P1,1,0"), ([1, HOLD], "P0,1,0")),
}


def places(name: str, params: str) -> int:
    """How many places the cursor of a game has on a board of these
    parameters."""
    if name == "dominosa":  # the numbers 0 to n, and the sides between them
        n = int(re.match(r"\d+", params)[0])
        return (2 * n + 3) * (2 * n + 1)
    w, h = (int(v) for v in re.match(r"(\d+)x(\d+)", params).groups())
    if name in ("galaxies", "palisade"):  # cells, sides and corners, inside
        return (2 * w - 1) * (2 * h - 1)
    if name == "tracks":  # cells and the sides between them
        return w * h + (w - 1) * h + w * (h - 1)
    if name == "twiddle":  # the blocks of n by n
        n = int(re.search(r"n(\d+)", params)[1])
        return (w - n + 1) * (h - n + 1)
    return w * h


def choose(sim, home, game: int) -> bytes:
    """From the chooser of a first run, open a game that must be in it."""
    wait_picture(sim)
    turn(sim, game)
    tap(sim)
    name, title = GAMES[game]
    wait_until(f"{title} in the chooser", lambda: current(home) == name)
    return in_game(sim, home, game)


def do(sim, script) -> None:
    for step in script:
        if step == TAP:
            tap(sim)
        elif step == HOLD:
            sim.key(SELECT, True)
            wait_for(sim, "mark of a hold", held_mark, timeout=2)
            sim.key(SELECT, False)
            wait_for(sim, "mark to go", lambda f: not held_mark(f))
        else:
            turn(sim, step)
        sim.wait_stable(quiet=0.2, timeout=LIMIT)


def nearly_same(first: bytes, second: bytes) -> bool:
    """The same but for a few pixels, which a puzzle may leave at the edge of
    a cell that it draws again. A cursor or a move changes far more."""
    if same(first, second):
        return True
    differing = 0
    for start in range(0, len(first), 1920):
        a, b = first[start : start + 1920], second[start : start + 1920]
        if a != b:
            differing += sum(
                any(abs(a[i + k] - b[i + k]) > 3 for k in range(3))
                for i in range(0, 1920, 4)
            )
            if differing > 100:
                return False
    return True


def held_in_file(sim, home, game: int) -> list[str]:
    """Have the game save by opening its menu, and give the moves it holds."""
    board = sim.latest_frame()
    changed(sim, lambda: tap(sim, BACK), "menu")
    found = moves(saved_file(home, game))
    changed(sim, lambda: tap(sim, BACK), "board again")
    wait_for(sim, "board as before", lambda f: nearly_same(f, board))
    return found


@pytest.mark.parametrize("name", NAMES)
def test_opens_moves_and_acts(tmp_path, name):
    home = tmp_path / "home"
    game = OLD + NAMES.index(name)
    (tap_script, tapped), held = ACTS[name]
    path = saved_file(home, game)
    with launch(home) as sim:
        start = choose(sim, home, game)
        assert value(path, "GAME") == GAMES[game][1]
        assert not same(turn(sim, 1), start), "the wheel does not move"
        assert nearly_same(turn(sim, -1), start)

        do(sim, tap_script)
        assert held_in_file(sim, home, game) == [tapped]
        time.sleep(0.5)  # its going to sleep after the last picture counts too
        assert rate(sim, 1) == 0, "it wakes by itself after a move"
        if held:
            menu(sim, UNDO)
            turn(sim, -sum(s for s in tap_script if isinstance(s, int)))
            do(sim, held[0])
            assert held_in_file(sim, home, game) == [held[1]]

        # Another size from the menu is a new game that can be played.
        before = value(path, "PARAMS")
        menu(sim, SIZE)
        turn(sim, 1)
        tap(sim)
        wait_until("a new size", lambda: value(path, "PARAMS") != before)
        other = wait_picture(sim)
        assert not same(turn(sim, 1), other), "the wheel does not move"
        assert sim.close() == 0


# The cursor's colour, as the bytes of a pixel.
_RING = bytes((255, 0, 255, 255))


def ring_at(frame: bytes):
    """Where the frame round the cursor is: its first and its last pixel."""
    first, last = frame.find(_RING), frame.rfind(_RING)
    assert first >= 0, "no cursor is to be seen"
    return tuple(divmod(at // 4, 480) for at in (first, last))


@pytest.mark.parametrize("name", NAMES)
def test_every_cell_can_be_reached(tmp_path, name):
    home = tmp_path / "home"
    game = OLD + NAMES.index(name)
    with launch(home) as sim:
        choose(sim, home, game)
        count = places(name, value(saved_file(home, game), "PARAMS"))
        seen = [ring_at(sim.latest_frame())]
        for click in range(1, count):
            at = ring_at(turn(sim, 1))
            assert at not in seen, f"click {click} went back to a place"
            seen.append(at)
        assert ring_at(turn(sim, 1)) == seen[0], "not at the first place again"
        for click, expected in enumerate(reversed(seen), 1):
            assert ring_at(turn(sim, -1)) == expected, (
                f"turning back left the path at click {click}"
            )
        assert held_in_file(sim, home, game) == []
        assert sim.close() == 0


@pytest.mark.parametrize("name", NAMES)
def test_saves_and_returns(tmp_path, name):
    home = tmp_path / "home"
    game = OLD + NAMES.index(name)
    script, move = ACTS[name][0]
    with launch(home) as sim:
        choose(sim, home, game)
        do(sim, script)
        turn(sim, 1)
        board = sim.wait_stable(quiet=0.5, timeout=LIMIT)
        assert sim.close() == 0
    assert moves(saved_file(home, game)) == [move]
    with launch(home, seed="2") as sim:
        back = in_game(sim, home, game)
        assert nearly_same(back, board), "board or cursor changed"
        assert held_in_file(sim, home, game) == [move]
        assert sim.close() == 0


def test_the_chooser_scrolls_through_all_games(tmp_path):
    def arrows(frame):
        """Whether something is drawn right of the list, at top and bottom."""
        back = frame[:4]
        found = [
            any(
                frame[(y * 480 + x) * 4 :][:4] != back
                for y in range(*rows)
                for x in range(454, 476)
            )
            for rows in ((40, 100), (300, 360))
        ]
        return tuple(found)

    with launch(tmp_path / "home") as sim:
        seen = [wait_picture(sim)]
        for _ in range(len(GAMES) + 3):
            frame = turn(sim, 1)
            if same(frame, seen[0]):
                break
            assert not any(same(frame, other) for other in seen)
            seen.append(frame)
        missing = [title for _, title in GAMES[len(seen) :]]
        assert len(seen) == len(GAMES), f"not in the chooser: {missing}"
        assert arrows(seen[0]) == (False, True), "no sign of more below"
        assert arrows(seen[len(seen) // 2]) == (True, True)
        assert arrows(seen[-1]) == (True, False), "no sign of more above"
        # Past an end it goes to the other, as it did with seven.
        assert same(turn(sim, -1), seen[-1])
        assert same(turn(sim, 1), seen[0])
        assert sim.close() == 0


def said(home, name: str) -> list[str]:
    log = (Path(home) / "app.log").read_text()
    return re.findall(rf"^puzzles: help {name}: (.+)$", log, re.M)


def test_each_game_says_what_to_do(tmp_path):
    texts = []
    # The added games first, so that what is missing is named first.
    for game in [*range(OLD, len(GAMES)), *range(OLD)]:
        name, title = GAMES[game]
        home = tmp_path / name
        with launch(home) as sim:
            board = choose(sim, home, game)
            shown = changed(sim, lambda: tap(sim, BACK), "menu")
            turn(sim, HELP)
            item = sim.latest_frame()
            page = changed(sim, lambda: tap(sim), "text")
            wait_until(f"{title} to say what to do", lambda: said(home, name))
            text = said(home, name)[-1]
            assert not same(page, shown)
            # All of it is on the screen, with room to spare.
            back = page[:4]
            for y in range(360):
                for x in range(480):
                    if x < 6 or x >= 474 or y < 4 or y >= 356:
                        assert page[(y * 480 + x) * 4 :][:4] == back, (
                            f"{title}: the text reaches the edge at {x},{y}"
                        )
            sentences = [s for s in re.split(r"(?<=[.!?])\s+", text.strip()) if s]
            assert 1 <= len(sentences) <= 2, f"{title}: {text}"
            assert text.endswith("."), f"{title}: {text}"
            assert "Select" in text and "held Select" in text, f"{title}: {text}"
            texts.append(text)
            again = changed(sim, lambda: tap(sim, BACK), "menu again")
            assert same(again, item)
            assert same(changed(sim, lambda: tap(sim, BACK), "board"), board)
            assert sim.close() == 0
    assert len(set(texts)) == len(GAMES), "two games say the same"
