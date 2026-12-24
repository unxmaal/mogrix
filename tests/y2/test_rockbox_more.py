"""Rockblox, Bubbles and Jewels, three Rockbox games, in the pretend player.

Build them and the installer first:
    uv run mogrix y2 build rockbox_rockblox --target host
    uv run mogrix y2 build rockbox_bubbles --target host
    uv run mogrix y2 build rockbox_jewels --target host
    cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml

The games are not ours to change, and their pieces, bubbles and jewels are
seeded by the clock: nothing here depends on what is dealt. What a game holds
is read from its picture, and for Jewels from its saved file too.
"""

from __future__ import annotations

import random
import struct
import time

import pytest

from mogrix.y2 import recipe as recipes
from mogrix.y2.hostsim import BACK, SELECT, HostSim
from tests.y2.puzhelpers import changed, same, turn, wait_for
from tests.y2 import rbxhelpers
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
    message,
    quick,
    sleeps,
    wait_menu,
)

NAMES = {"rockblox": "Rockblox", "bubbles": "Bubbles", "jewels": "Jewels"}
each = pytest.mark.parametrize("game", list(NAMES))

SHOTS = recipes.WORK / "shots" / "A14"
_ROW = 480 * 4
_WHITE = bytes((255, 255, 255, 255))


def save_picture(sim: HostSim, name: str, frame=None) -> None:
    rbxhelpers.save_picture(sim, name, frame, folder=SHOTS)


def pixel(frame: bytes, x: int, y: int) -> bytes:
    at = y * _ROW + x * 4
    return frame[at : at + 4]


def region(frame: bytes, left: int, top: int, width: int, height: int):
    return b"".join(
        frame[y * _ROW + left * 4 : y * _ROW + (left + width) * 4]
        for y in range(top, top + height)
    )


def pause(sim: HostSim) -> bytes:
    quick(sim, BACK)
    return wait_menu(sim)


# ---- Rockblox ----

# The board is 10 by 20 cells of 18 pixels, from (129, 0). A piece, and what
# has landed, is bright; the shadow of where a piece will land is dim. A new
# piece is in the top rows, and what was dropped here never reaches them.
_TOP = 8


def cells(frame: bytes) -> dict[tuple[int, int], bytes]:
    if in_menu(frame):
        return {}
    found = {}
    for column in range(10):
        for row in range(20):
            colour = pixel(frame, 129 + column * 18 + 9, row * 18 + 9)
            if max(colour[:3]) >= 100:
                found[column, row] = colour
    return found


def piece(frame: bytes) -> set[tuple[int, int]]:
    return {at for at in cells(frame) if at[1] < _TOP}


def landed(frame: bytes) -> dict:
    return {at: c for at, c in cells(frame).items() if at[1] >= _TOP}


def preview(frame: bytes) -> bytes:
    return region(frame, 18, 17, 72, 72)


def left_of(found) -> int:
    return min(column for column, _ in found)


def top_of(found) -> int:
    return min(row for _, row in found)


def shape(found) -> frozenset:
    left, top = left_of(found), top_of(found)
    return frozenset((column - left, row - top) for column, row in found)


SQUARE = frozenset({(0, 0), (1, 0), (0, 1), (1, 1)})


def wait_piece(sim: HostSim, what="piece", ready=lambda p: True) -> bytes:
    return wait_for(
        sim, what, lambda f: len(piece(f)) == 4 and ready(piece(f))
    )


def start_rockblox(sim: HostSim) -> bytes:
    wait_menu(sim)
    quick(sim)  # Start New Game
    return wait_piece(sim)


def move_piece(sim: HostSim, clicks: int) -> bytes:
    before = piece(wait_piece(sim))
    sim.wheel(clicks)
    return wait_piece(
        sim, "move of the piece",
        lambda p: shape(p) == shape(before)
        and left_of(p) == left_of(before) + clicks,
    )


def drop(sim: HostSim) -> bytes:
    """Hold Select until the piece has landed and there is a new one."""
    count = len(landed(wait_piece(sim)))
    sim.key(SELECT, True)
    # Falling by itself, it would take more than five seconds to land.
    frame = wait_for(
        sim, "drop",
        lambda f: len(piece(f)) == 4 and len(landed(f)) == count + 4,
        timeout=2,
    )
    sim.key(SELECT, False)
    return frame


def paused_board_is_kept(before: bytes, after: bytes) -> None:
    """The same landed cells, next piece and piece, which may have fallen on."""
    assert landed(after) == landed(before)
    assert preview(after) == preview(before)
    old, new = piece(before), piece(after)
    assert shape(new) == shape(old)
    assert left_of(new) == left_of(old)
    assert 0 <= top_of(new) - top_of(old) <= 2


# ---- Jewels ----

# The board is 8 by 8 cells of 45 pixels, from (0, 0). A white frame is the
# cursor, or the neighbour that a taken jewel would be swapped with.


def cursor(frame: bytes) -> tuple[int, int] | None:
    if in_menu(frame):
        return None
    found = [
        (x, y)
        for x in range(8)
        for y in range(8)
        if region(frame, x * 45 + 3, y * 45 + 1, 39, 1) == _WHITE * 39
    ]
    return found[0] if len(found) == 1 else None


def wait_cursor(sim: HostSim, at: tuple[int, int], timeout=15) -> bytes:
    wait_for(sim, f"cursor at {at}", lambda f: cursor(f) == at, timeout)
    return sim.wait_stable(quiet=0.3, timeout=timeout)


def start_jewels(sim: HostSim) -> bytes:
    wait_menu(sim)
    quick(sim)  # Start New Game
    return wait_cursor(sim, (0, 0))  # once the jewels have fallen


def go_to(sim: HostSim, x: int, y: int) -> bytes:
    here = cursor(sim.latest_frame())
    clicks = (y * 8 + x - here[1] * 8 - here[0]) % 64
    turn(sim, clicks if clicks <= 32 else clicks - 64)
    return wait_cursor(sim, (x, y))


def saved_jewels(sim: HostSim, home) -> tuple[list[list[int]], int]:
    """The board as rows of kinds, and the whole score.

    The game saves when it is hidden, and shows its menu when it is back.
    """
    here = cursor(sim.latest_frame())
    hide_and_show(sim)
    wait_menu(sim)
    data = (home / "jewels.save").read_bytes()
    quick(sim, BACK)
    wait_cursor(sim, here)
    assert len(data) == 600, len(data)
    score, _, level, _, _ = struct.unpack_from("<5I", data)
    kinds = [struct.unpack_from("<i", data, 20 + 8 * n)[0] for n in range(72)]
    # The first row is above the picture.
    rows = [kinds[n : n + 8] for n in range(8, 72, 8)]
    return rows, (level - 1) * 100 + score


def makes_three(rows) -> bool:
    lines = rows + [list(column) for column in zip(*rows)]
    return any(
        line[n] and line[n] == line[n + 1] == line[n + 2]
        for line in lines
        for n in range(6)
    )


def find_swap(rows, scores: bool):
    """A jewel and its neighbour, to the right or below, as two places."""
    for y in range(8):
        for x in range(8):
            for u, v in ((x + 1, y), (x, y + 1)):
                if u > 7 or v > 7 or rows[y][x] == rows[v][u]:
                    continue
                tried = [list(row) for row in rows]
                tried[y][x], tried[v][u] = rows[v][u], rows[y][x]
                if makes_three(tried) == scores:
                    return (x, y), (u, v)
    raise AssertionError(f"no swap that scores={scores}: {rows}")


def aim_swap(sim: HostSim, take, other) -> None:
    """Take the jewel at `take` and turn the frame to `other`."""
    go_to(sim, *take)
    quick(sim)
    wait_for(sim, "jewel taken", lambda f: cursor(f) not in (None, take))
    for _ in range(4):
        if cursor(sim.latest_frame()) == other:
            return
        turn(sim, 1)
    raise AssertionError(f"the frame never reached {other}")


def swap(sim: HostSim, take, other) -> bytes:
    aim_swap(sim, take, other)
    quick(sim)
    return wait_cursor(sim, take)


# ---- Bubbles ----

# The level and score are left of x = 108; the board is 264 wide; the cannon
# and its arrow are below row 270.


def bubble_board(frame: bytes) -> bytes:
    return region(frame, 108, 0, 264, 270)


def wait_bubbles(sim: HostSim) -> bytes:
    wait_for(sim, "board", lambda f: not in_menu(f))
    return sim.wait_stable(quiet=0.4, timeout=5)


def fire(sim: HostSim) -> None:
    """Fire, and return once the bubble is on its way."""
    before = bubble_board(sim.latest_frame())
    quick(sim)
    wait_for(sim, "bubble in flight", lambda f: bubble_board(f) != before)


def start_falling(sim: HostSim) -> None:
    """Start New Game, and return once the jewels are coming in."""
    quick(sim)
    wait_for(sim, "falling jewels", lambda f: not in_menu(f))


def start_bubbles(sim: HostSim) -> bytes:
    wait_menu(sim)
    quick(sim)  # Start New Game
    return wait_bubbles(sim)


def shoot(sim: HostSim) -> bytes:
    """Fire, and give the picture once nothing moves."""
    changed(sim, lambda: quick(sim), "shot")
    return sim.wait_stable(quiet=0.4, timeout=5)


# ---- to the end of a game ----

#: Where "High Scores" is in the first menu when there is no game to resume.
HIGH_SCORES = {"rockblox": 2, "bubbles": 2, "jewels": 3}


def high_scores(sim: HostSim, game: str) -> bytes:
    """From the first menu to the High Scores page, and back."""
    turn(sim, HIGH_SCORES[game])
    changed(sim, lambda: quick(sim), "high scores")
    page = sim.wait_stable(quiet=0.3, timeout=5)
    changed(sim, lambda: quick(sim, BACK), "first menu again")
    turn(sim, -HIGH_SCORES[game])
    return page


def turned_shapes(found) -> list[frozenset]:
    """The ways in which a piece of this shape can be turned."""
    ways = [shape(found)]
    for _ in range(3):
        turned = {(-row, column) for column, row in ways[-1]}
        if shape(turned) not in ways:
            ways.append(shape(turned))
    return ways


def best_place(found, settled) -> tuple[frozenset, int]:
    """How to turn the piece, and its left column, to fill rows well."""
    choices = []
    for way in turned_shapes(found):
        for left in range(10 - max(column for column, _ in way)):
            def fits(top):
                return all(
                    top + row < 20 and (left + column, top + row) not in settled
                    for column, row in way
                )

            top = 0
            while fits(top + 1):
                top += 1
            board = set(settled)
            board |= {(left + column, top + row) for column, row in way}
            full = sum(all((c, r) in board for c in range(10)) for r in range(20))
            holes, tops = 0, []
            for column in range(10):
                rows = [r for c, r in board if c == column]
                tops.append(min(rows, default=20))
                holes += 20 - tops[-1] - len(rows)
            uneven = sum(abs(a - b) for a, b in zip(tops, tops[1:]))
            depth = sum(top + row for _, row in way)  # the lower, the better
            worth = 100 * full - 8 * holes + depth - 2 * uneven
            choices.append((worth, len(choices), way, left))
    return max(choices)[2:]


def clear_a_row(sim: HostSim) -> None:
    """Play until a full row has gone, which is what scores."""
    for _ in range(30):
        frame = wait_piece(sim)
        settled = landed(frame)
        way, left = best_place(piece(frame), set(settled))
        for _ in range(3):
            now = shape(piece(wait_piece(sim)))
            if now == way:
                break
            quick(sim)
            wait_piece(sim, "turn", lambda p: shape(p) != now)
        clicks = left - left_of(piece(wait_piece(sim)))
        if clicks:
            move_piece(sim, clicks)
        sim.key(SELECT, True)
        frame = wait_for(
            sim, "drop",
            lambda f: len(piece(f)) == 4 and landed(f) != settled,
            timeout=3,
        )
        sim.key(SELECT, False)
        if len(landed(frame)) < len(settled) + 4:
            return
    pytest.fail("no row was filled")


def fill_up(sim: HostSim) -> None:
    """Drop pieces where they appear until the game says that it is over."""
    for _ in range(60):
        sim.key(SELECT, True)
        end = time.monotonic() + 0.9  # to drop, and to land
        while time.monotonic() < end:
            if message(sim.latest_frame()):
                return
            time.sleep(0.02)
        sim.key(SELECT, False)
    pytest.fail("the board never filled")


def _ends_rockblox(home) -> int | None:
    with launch("rockblox", home) as sim:
        start_rockblox(sim)
        clear_a_row(sim)
        fill_up(sim)
        close_at_message(sim)
    return None  # what it is depends on the pieces


def _ends_bubbles(home) -> int:
    with launch("bubbles", home) as sim:
        start_bubbles(sim)
        close(sim, "in play")
    # The game's own saved file, with a score, and the ceiling brought down so
    # far that the next shot leaves bubbles below the line.
    saved = home / "bubbles.save"
    data = bytearray(saved.read_bytes())
    assert len(data) == 1632, len(data)
    struct.pack_into("<I", data, 0, 1234)  # score
    struct.pack_into("<i", data, 16, 8)  # how far the ceiling is down
    saved.write_bytes(data)
    with launch("bubbles", home) as sim:
        wait_menu(sim)
        quick(sim)  # Resume Game
        wait_bubbles(sim)
        quick(sim)
        close_at_message(sim)
    return 1234


def _ends_jewels(home) -> int:
    with launch("jewels", home) as sim:
        start_jewels(sim)
        close(sim, "in play")
    # The game's own saved file, with a score, and jewels that no swap helps.
    saved = home / "jewels.save"
    data = bytearray(saved.read_bytes())
    assert len(data) == 600, len(data)
    struct.pack_into("<I", data, 0, 42)  # score
    rows = [[1 + (x + 3 * y) % 7 for x in range(8)] for y in range(9)]
    with pytest.raises(AssertionError):
        find_swap(rows[1:], scores=True)
    for n, kind in enumerate(kind for row in rows for kind in row):
        struct.pack_into("<i", data, 20 + 8 * n, kind)
    saved.write_bytes(data)
    with launch("jewels", home) as sim:
        wait_menu(sim)
        quick(sim)  # Resume Game
        wait_cursor(sim, (0, 0))
        sim.wheel(1)  # the game looks for a swap after each input
        close_at_message(sim)
    return 42


#: Waits for a game that was just started.
STARTED = {
    "rockblox": wait_piece,
    "bubbles": wait_bubbles,
    "jewels": lambda sim: wait_cursor(sim, (0, 0)),
}


# ---- the tests ----


def _opens_and_plays_rockblox(home):
    with launch("rockblox", home) as sim:
        save_picture(sim, "rockblox-menu", wait_menu(sim))
        quick(sim)
        save_picture(sim, "rockblox-play", wait_piece(sim))
        move_piece(sim, 1)
        move_piece(sim, -1)
        move_piece(sim, -1)
        # A square looks the same when turned: play on until another comes.
        for _ in range(4):
            found = piece(wait_piece(sim))
            if shape(found) != SQUARE:
                break
            save_picture(sim, "rockblox-action", drop(sim))
        else:
            pytest.fail("four squares in a row")
        quick(sim)
        turned = wait_piece(sim, "turn", lambda p: shape(p) != shape(found))
        assert top_of(piece(turned)) < _TOP - 4, "a tap dropped the piece"
        save_picture(sim, "rockblox-action", drop(sim))
        close(sim, "in play")


def _opens_and_plays_bubbles(home):
    with launch("bubbles", home) as sim:
        save_picture(sim, "bubbles-menu", wait_menu(sim))
        quick(sim)
        first = wait_bubbles(sim)
        save_picture(sim, "bubbles-play", first)
        aimed = turn(sim, 1)
        assert bubble_board(aimed) == bubble_board(first)
        assert same(turn(sim, -1), first)
        turn(sim, -12)
        before = sim.latest_frame()
        fire(sim)
        save_picture(sim, "bubbles-action")
        after = sim.wait_stable(quiet=0.4, timeout=5)
        assert bubble_board(after) != bubble_board(before)
        save_picture(sim, "bubbles-shot", after)
        close(sim, "in play")


def _opens_and_plays_jewels(home):
    with launch("jewels", home) as sim:
        save_picture(sim, "jewels-menu", wait_menu(sim))
        quick(sim)
        save_picture(sim, "jewels-play", wait_cursor(sim, (0, 0)))
        turn(sim, 1)
        wait_cursor(sim, (1, 0))
        turn(sim, -1)
        wait_cursor(sim, (0, 0))

        # Select takes a jewel, the wheel goes round its neighbours, and
        # Back lets it go without pausing.
        turn(sim, 9)
        still = wait_cursor(sim, (1, 1))
        quick(sim)
        taken = wait_cursor(sim, (2, 1))
        assert region(taken, 50, 50, 35, 35) != region(still, 50, 50, 35, 35)
        save_picture(sim, "jewels-taken", taken)
        for place in ((1, 2), (0, 1), (1, 0), (2, 1)):
            turn(sim, 1)
            wait_cursor(sim, place)
        quick(sim, BACK)
        assert same(wait_cursor(sim, (1, 1)), still)

        # A swap that makes nothing is taken back.
        rows, score = saved_jewels(sim, home)
        take, other = find_swap(rows, scores=False)
        go_to(sim, *take)
        still = sim.latest_frame()
        assert same(swap(sim, take, other), still)
        assert saved_jewels(sim, home) == (rows, score)

        take, other = find_swap(rows, scores=True)
        aim_swap(sim, take, other)
        quick(sim)
        wait_for(sim, "swap", lambda f: cursor(f) is None)
        save_picture(sim, "jewels-action")
        wait_cursor(sim, take)
        new_rows, new_score = saved_jewels(sim, home)
        assert new_score > score
        assert new_rows != rows
        close(sim, "in play")


@each
def test_opens_and_plays(tmp_path, game):
    {"rockblox": _opens_and_plays_rockblox,
     "bubbles": _opens_and_plays_bubbles,
     "jewels": _opens_and_plays_jewels}[game](tmp_path / "home")


def _pause_rockblox(home):
    with launch("rockblox", home) as sim:
        back_stays(sim)
        quick(sim)
        wait_piece(sim)
        drop(sim)
        for code in (BACK, SELECT):  # Back again, or Resume Game
            before = move_piece(sim, 1)
            save_picture(sim, "rockblox-pause", pause(sim))
            draws_nothing(sim)
            quick(sim, code)
            after = wait_piece(sim, "game again")
            paused_board_is_kept(before, after)
            row = top_of(piece(after))
            wait_piece(sim, "fall", lambda p: top_of(p) > row)
        close(sim, "after resuming")


def _pause_bubbles(home):
    with launch("bubbles", home) as sim:
        back_stays(sim)
        quick(sim)
        wait_bubbles(sim)
        turn(sim, 4)
        before = shoot(sim)
        for code in (BACK, SELECT):
            save_picture(sim, "bubbles-pause", pause(sim))
            draws_nothing(sim)
            quick(sim, code)
            assert same(wait_bubbles(sim), before)
        turn(sim, 1)
        close(sim, "after resuming")


def _pause_jewels(home):
    with launch("jewels", home) as sim:
        back_stays(sim)
        quick(sim)
        wait_cursor(sim, (0, 0))
        turn(sim, 3)
        before = wait_cursor(sim, (3, 0))
        for code in (BACK, SELECT):
            save_picture(sim, "jewels-pause", pause(sim))
            draws_nothing(sim)
            quick(sim, code)
            assert same(wait_cursor(sim, (3, 0)), before)
        turn(sim, 1)
        close(sim, "after resuming")


@each
def test_back_pauses_and_resumes(tmp_path, game):
    {"rockblox": _pause_rockblox,
     "bubbles": _pause_bubbles,
     "jewels": _pause_jewels}[game](tmp_path / "home")


def _goes_on_rockblox(home):
    with launch("rockblox", home) as sim:
        start_rockblox(sim)
        drop(sim)
        drop(sim)
        before = move_piece(sim, 2)
        close(sim, "in play")
    with launch("rockblox", home) as sim:
        wait_menu(sim)
        quick(sim)  # Resume Game
        paused_board_is_kept(before, wait_piece(sim, "the saved game"))
        before = move_piece(sim, -1)
        pause(sim)
        close(sim, "in the menu")
    with launch("rockblox", home) as sim:
        wait_menu(sim)
        quick(sim)
        paused_board_is_kept(before, wait_piece(sim, "the saved game"))
        close(sim, "resumed again")


def _closed_and_resumed(game, home, before: bytes, wait_board):
    """Start again, choose Resume, and find the same picture."""
    with launch(game, home) as sim:
        wait_menu(sim)
        quick(sim)  # Resume Game
        assert same(wait_board(sim), before), "not the board that was closed"
        pause(sim)
        close(sim, "in the menu")
    with launch(game, home) as sim:
        wait_menu(sim)
        quick(sim)
        assert same(wait_board(sim), before), "lost by closing in the menu"
        close(sim, "resumed again")


def _goes_on_bubbles(home):
    with launch("bubbles", home) as sim:
        first = start_bubbles(sim)
        turn(sim, -10)
        before = shoot(sim)
        assert bubble_board(before) != bubble_board(first)
        close(sim, "in play")
    _closed_and_resumed("bubbles", home, before, wait_bubbles)


def _goes_on_jewels(home):
    with launch("jewels", home) as sim:
        start_jewels(sim)
        rows, _ = saved_jewels(sim, home)
        swap(sim, *find_swap(rows, scores=True))
        before = go_to(sim, 0, 0)  # where a game that is resumed has it
        close(sim, "in play")
    _closed_and_resumed(
        "jewels", home, before, lambda sim: wait_cursor(sim, (0, 0))
    )


@each
def test_a_closed_game_goes_on(tmp_path, game):
    {"rockblox": _goes_on_rockblox,
     "bubbles": _goes_on_bubbles,
     "jewels": _goes_on_jewels}[game](tmp_path / "home")


@each
def test_closing_at_game_over_keeps_the_score(tmp_path, game):
    home = tmp_path / "home"
    with launch(game, home) as sim:
        wait_menu(sim)
        empty = high_scores(sim, game)
        close(sim, "in the first menu")

    expected = {"rockblox": _ends_rockblox,
                "bubbles": _ends_bubbles,
                "jewels": _ends_jewels}[game](home)

    saved = home / f"{game}.score"
    best = saved.read_text()
    score = int(best.split(":")[0])
    assert score > 0, f"the score is lost: {best!r}"
    assert expected in (None, score), best
    with launch(game, home) as sim:
        wait_menu(sim)
        assert not same(high_scores(sim, game), empty)
        close(sim, "in the first menu")
    assert saved.read_text() == best


def _bubbles_held(home) -> bytes:
    """What a saved game of Bubbles holds, without its clocks."""
    data = (home / "bubbles.save").read_bytes()
    assert len(data) == 1632, len(data)
    # To the two waiting bubbles, and from the board on.
    return data[:68] + data[96:]


def test_a_shot_under_way_is_still_to_be_fired(tmp_path):
    home = tmp_path / "home"
    with launch("bubbles", home) as sim:
        start_bubbles(sim)
        # As far to the left as it goes, for a long flight off the wall.
        changed(sim, lambda: sim.wheel(-38), "aim")
        before = sim.wait_stable(quiet=0.4, timeout=5)
        close(sim, "before the shot")
    held = _bubbles_held(home)

    with launch("bubbles", home) as sim:
        wait_menu(sim)
        quick(sim)  # Resume Game
        assert same(wait_bubbles(sim), before)
        fire(sim)
        close(sim, "while the bubble flies")
    assert _bubbles_held(home) == held, "the shot is lost"

    with launch("bubbles", home) as sim:
        wait_menu(sim)
        quick(sim)
        assert same(wait_bubbles(sim), before), "not as before the shot"
        assert bubble_board(shoot(sim)) != bubble_board(before)
        close(sim, "in play")


@each
def test_a_damaged_save_is_left_out(tmp_path, game):
    home = tmp_path / "home"
    saved = home / f"{game}.{'resume' if game == 'rockblox' else 'save'}"
    with launch(game, home) as sim:
        fresh = wait_menu(sim)
        quick(sim)
        STARTED[game](sim)
        close(sim, "in play")
    whole = saved.read_bytes()
    chance = random.Random(14)
    damaged = {
        "truncated": whole[: len(whole) // 2],
        "random, of the same size": chance.randbytes(len(whole)),
        "random, longer": chance.randbytes(len(whole) + 100),
        "empty": b"",
    }
    for how, content in damaged.items():
        for path in home.iterdir():  # the scores and the levels too
            path.write_bytes(chance.randbytes(200))
        saved.write_bytes(content)
        with launch(game, home) as sim:
            # No Resume Game: the menu of a first run.
            assert same(wait_menu(sim), fresh), how
            quick(sim)
            STARTED[game](sim)
            close(sim, how)


def _hidden_rockblox(home):
    with launch("rockblox", home) as sim:
        hide_with_select_down(sim, wait_menu(sim))  # no game starts
        quick(sim)
        wait_piece(sim)
        before = move_piece(sim, 1)
        sim.key(SELECT, True)
        hide_and_show(sim)
        sim.key(SELECT, False)
        menu = wait_menu(sim)
        draws_nothing(sim)
        hide_with_select_down(sim, menu)
        quick(sim, BACK)
        # Neither turned nor dropped by the release that hiding brought.
        paused_board_is_kept(before, wait_piece(sim, "game again"))
        sim.visible(False)
        close(sim, "while hidden")


def _hidden_bubbles(home):
    with launch("bubbles", home) as sim:
        hide_with_select_down(sim, wait_menu(sim))
        quick(sim)
        wait_bubbles(sim)
        before = turn(sim, 3)
        hide_and_show(sim)
        menu = wait_menu(sim)
        draws_nothing(sim)
        hide_with_select_down(sim, menu)
        quick(sim, BACK)
        assert same(wait_bubbles(sim), before)
        fire(sim)
        hide_and_show(sim)  # hidden while the bubble flies
        wait_menu(sim)
        draws_nothing(sim)
        sim.visible(False)
        close(sim, "while hidden")


def _hidden_jewels(home):
    with launch("jewels", home) as sim:
        hide_with_select_down(sim, wait_menu(sim))
        start_falling(sim)
        hide_and_show(sim)  # hidden while the jewels fall
        menu = wait_menu(sim, timeout=15)
        draws_nothing(sim)
        hide_with_select_down(sim, menu)
        quick(sim, BACK)
        wait_cursor(sim, (0, 0))
        turn(sim, 3)
        before = wait_cursor(sim, (3, 0))
        hide_and_show(sim)
        wait_menu(sim)
        draws_nothing(sim)
        quick(sim, BACK)
        assert same(wait_cursor(sim, (3, 0)), before)
        sim.visible(False)
        close(sim, "while hidden")


@each
def test_hidden_pauses_and_draws_nothing(tmp_path, game):
    {"rockblox": _hidden_rockblox,
     "bubbles": _hidden_bubbles,
     "jewels": _hidden_jewels}[game](tmp_path / "home")


def _open_and_leave(sim: HostSim, item: int, where: str) -> None:
    """Sleep on a page of the first menu, and come back to Start New Game."""
    turn(sim, item)
    changed(sim, lambda: quick(sim), where)
    sleeps(sim, where)
    changed(sim, lambda: quick(sim, BACK), "first menu again")
    turn(sim, -item)


def _sleeps_rockblox(home):
    with launch("rockblox", home) as sim:
        wait_menu(sim)
        sleeps(sim, "the first menu")
        _open_and_leave(sim, 1, "help")
        _open_and_leave(sim, 2, "the high scores")
        quick(sim)
        wait_piece(sim)
        busy(sim)
        pause(sim)
        sleeps(sim, "the pause menu")
        turn(sim, 2)
        sleeps(sim, "the pause menu after the wheel")
        close(sim, "in the pause menu")


def _sleeps_bubbles(home):
    with launch("bubbles", home) as sim:
        wait_menu(sim)
        sleeps(sim, "the first menu")
        _open_and_leave(sim, 1, "the levels")
        _open_and_leave(sim, 2, "the high scores")
        quick(sim)
        wait_bubbles(sim)
        sleeps(sim, "a game that waits for the shot")
        quick(sim)
        busy(sim)
        pause(sim)
        sleeps(sim, "the pause menu")
        close(sim, "in the pause menu")


def _sleeps_jewels(home):
    with launch("jewels", home) as sim:
        wait_menu(sim)
        sleeps(sim, "the first menu")
        _open_and_leave(sim, 1, "the modes")
        _open_and_leave(sim, 2, "help")
        quick(sim)
        busy(sim)
        wait_cursor(sim, (0, 0))
        sleeps(sim, "a game that waits for a move")
        pause(sim)
        sleeps(sim, "the pause menu")
        close(sim, "in the pause menu")


@each
def test_it_sleeps_in_menus(tmp_path, game):
    {"rockblox": _sleeps_rockblox,
     "bubbles": _sleeps_bubbles,
     "jewels": _sleeps_jewels}[game](tmp_path / "home")


def _closes_moving_rockblox(home):
    with launch("rockblox", home) as sim:
        start_rockblox(sim)
        sim.key(SELECT, True)  # held: the close comes as the piece drops
        close(sim, "with Select held")


def _closes_moving_bubbles(home):
    with launch("bubbles", home) as sim:
        start_bubbles(sim)
        fire(sim)
        close(sim, "while a bubble flies")
    with launch("bubbles", home) as sim:
        wait_menu(sim)
        quick(sim)  # Resume Game
        wait_bubbles(sim)
        close(sim, "resumed")


def _closes_moving_jewels(home):
    with launch("jewels", home) as sim:
        wait_menu(sim)
        start_falling(sim)
        assert cursor(sim.latest_frame()) is None, "not falling"
        close(sim, "while the first jewels fall")
    with launch("jewels", home) as sim:
        start_jewels(sim)
        rows, _ = saved_jewels(sim, home)
        aim_swap(sim, *find_swap(rows, scores=True))
        quick(sim)
        wait_for(sim, "swap", lambda f: cursor(f) is None)
        close(sim, "while jewels move")
    with launch("jewels", home) as sim:
        wait_menu(sim)
        quick(sim)  # Resume Game, from before the swap
        wait_cursor(sim, (0, 0))
        assert saved_jewels(sim, home)[0] == rows
        close(sim, "resumed")


@each
def test_it_closes_while_things_move(tmp_path, game):
    {"rockblox": _closes_moving_rockblox,
     "bubbles": _closes_moving_bubbles,
     "jewels": _closes_moving_jewels}[game](tmp_path / "home")


@each
def test_the_bundle_installs_and_starts(tmp_path, monkeypatch, game):
    bundle_installs_and_starts(
        tmp_path, monkeypatch, game, NAMES[game], wait_menu
    )
