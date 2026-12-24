"""Puzzles: one program with seven of Simon Tatham's games and a chooser.

Build it first: uv run mogrix y2 build puzzles --target host
"""

from __future__ import annotations

import os
import time

import pytest

from mogrix.y2.hostsim import BACK, SELECT
from tests.y2.puzhelpers import (
    CHOOSE,
    FLOOD,
    LIGHTUP,
    MINES,
    NET,
    PATTERN,
    QUIT,
    SAMEGAME,
    SIZE,
    UNDO,
    changed,
    current,
    held_mark,
    in_game,
    launch,
    menu,
    moves,
    open_game,
    position,
    same,
    saved_file,
    saved_moves,
    switch_game,
    tap,
    turn,
    value,
    wait_end,
    wait_for,
    wait_picture,
    wait_until,
)
# The list of games, with those added after the first seven.
from tests.y2.test_puzzles_more import GAMES

# The games whose cursor the wheel walks by rows, and their cells at the size
# they start with: 5x5, 9x9, 10x10, 12x12, 7x7 and 5x5.
CELLS = {NET: 25, MINES: 81, PATTERN: 100, FLOOD: 144, LIGHTUP: 49, SAMEGAME: 25}


def test_chooser_lists_the_seven_games(tmp_path):
    with launch(tmp_path / "home") as sim:
        seen = [wait_picture(sim)]
        for _ in range(2 * len(GAMES)):
            frame = turn(sim, 1)
            if same(frame, seen[0]):
                break
            assert not any(same(frame, other) for other in seen)
            seen.append(frame)
        assert len(seen) == len(GAMES)
        assert same(turn(sim, -1), seen[-1])
        assert sim.close() == 0


def test_wheel_and_select_open_a_game(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        seen = [wait_picture(sim)]
        board = open_game(sim, home, 0)
        for game, (_, title) in enumerate(GAMES):
            if game:
                board = switch_game(sim, home, game - 1, game)
            assert value(saved_file(home, game), "GAME") == title
            assert not any(same(board, other) for other in seen), title
            seen.append(board)
        assert sim.close() == 0


def test_back_opens_the_menu_and_quit_ends_with_0(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        board = open_game(sim, home, NET)
        shown = changed(sim, lambda: tap(sim, BACK), "menu")
        assert not same(shown, board)
        back = changed(sim, lambda: tap(sim, BACK), "board again")
        assert same(back, board)
        changed(sim, lambda: tap(sim, BACK), "menu")
        turn(sim, QUIT)
        tap(sim)
        assert wait_end(sim) == 0
    assert current(home) == "net"


def test_wheel_visits_every_cell_once_and_retraces(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        previous = None
        for game, cells in CELLS.items():
            if previous is None:
                start = open_game(sim, home, game)
            else:
                start = switch_game(sim, home, previous, game)
            previous = game
            name = GAMES[game][0]
            seen = [start]
            for click in range(1, cells):
                frame = turn(sim, 1)
                assert not any(same(frame, other) for other in seen), (
                    f"{name}: click {click} went back to a cell"
                )
                seen.append(frame)
            assert same(turn(sim, 1), start), f"{name}: not at the first cell again"
            for click, expected in enumerate(reversed(seen), 1):
                assert same(turn(sim, -1), expected), (
                    f"{name}: turning back left the path at click {click}"
                )
            assert saved_moves(sim, home, game) == []
        assert sim.close() == 0


def test_held_wheel_moves_up_and_down_without_a_click(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        start = open_game(sim, home, NET)
        below = turn(sim, 5)  # one row of five
        assert same(turn(sim, -5), start)

        sim.key(SELECT, True)
        assert same(turn(sim, 1), below)
        time.sleep(0.8)  # past the time that would make a hold of it
        assert not held_mark(sim.latest_frame())
        sim.key(SELECT, False)
        time.sleep(0.3)
        assert same(sim.latest_frame(), below)

        sim.key(SELECT, True)
        assert same(turn(sim, -1), start)
        sim.key(SELECT, False)

        assert saved_moves(sim, home, NET) == []
        assert sim.close() == 0


def test_hold_select_is_the_second_click(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        open_game(sim, home, PATTERN)
        down = time.monotonic()
        sim.key(SELECT, True)
        wait_for(sim, "mark of a hold", held_mark, timeout=2)
        assert time.monotonic() - down > 0.4, "the mark came too soon"
        sim.key(SELECT, False)
        wait_for(sim, "mark to go", lambda frame: not held_mark(frame))
        # Pattern's second click empties a cell, its first fills it.
        assert saved_moves(sim, home, PATTERN) == ["E0,0,1,1"]

        turn(sim, 1)
        changed(sim, lambda: tap(sim), "filled cell")
        time.sleep(0.8)
        assert not held_mark(sim.latest_frame()), "a tap left a hold behind"
        assert saved_moves(sim, home, PATTERN) == ["E0,0,1,1", "F1,0,1,1"]

        # Let go of Select in a menu that was opened while it was down.
        sim.key(SELECT, True)
        shown = changed(sim, lambda: tap(sim, BACK), "menu")
        sim.key(SELECT, False)
        time.sleep(0.5)
        assert same(sim.latest_frame(), shown), "the release picked a menu item"
        assert sim.close() == 0


def _solve(grid: list[str], size: int) -> list[str]:
    """Colours that flood the whole grid from its first cell, one per move."""

    def region(cells):
        found, todo = {0}, [0]
        while todo:
            at = todo.pop()
            x, y = at % size, at // size
            for nx, ny in ((x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)):
                other = ny * size + nx
                if (0 <= nx < size and 0 <= ny < size and other not in found
                        and cells[other] == cells[0]):
                    found.add(other)
                    todo.append(other)
        return found

    def fill(cells, colour):
        filled = region(cells)
        return [colour if at in filled else c for at, c in enumerate(cells)]

    def reach(cells, depth):
        if depth == 0 or len(set(cells)) == 1:
            return len(region(cells)) + depth * len(cells)
        return max(
            reach(fill(cells, c), depth - 1)
            for c in set(cells) if c != cells[0]
        )

    chosen = []
    while len(set(grid)) > 1:
        colour = max(
            sorted(set(grid) - {grid[0]}), key=lambda c: reach(fill(grid, c), 2)
        )
        chosen.append(colour)
        grid = fill(grid, colour)
    return chosen


def test_flood_can_be_solved_with_wheel_and_select(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        open_game(sim, home, FLOOD)
        cells, limit = value(saved_file(home, FLOOD), "DESC").split(",")
        size = 12
        assert len(cells) == size * size
        solution = _solve(list(cells), size)
        assert len(solution) <= int(limit), "the test's own solver is too weak"

        grid, x, y = list(cells), 0, 0
        for colour in solution:
            tx, ty = min(
                ((at % size, at // size)
                 for at, c in enumerate(grid) if c == colour),
                key=lambda p: abs(p[0] - x) + abs(p[1] - y),
            )
            if ty != y:
                sim.key(SELECT, True)
                turn(sim, ty - y)
                sim.key(SELECT, False)
            turn(sim, tx - x)
            x, y = tx, ty
            changed(sim, lambda: tap(sim), "flood")
            sim.wait_stable(quiet=0.2, timeout=5)
            start = grid[0]
            todo, filled = [0], {0}
            while todo:
                at = todo.pop()
                for other in (at - 1, at + 1, at - size, at + size):
                    if (0 <= other < size * size and other not in filled
                            and (abs(other - at) == size
                                 or other // size == at // size)
                            and grid[other] == start):
                        filled.add(other)
                        todo.append(other)
            grid = [colour if at in filled else c for at, c in enumerate(grid)]

        assert len(set(grid)) == 1
        made = saved_moves(sim, home, FLOOD)
        assert made == [f"M{int(colour)}" for colour in solution]
        assert sim.close() == 0


def test_a_board_and_its_undo_survive_a_restart(tmp_path):
    home = tmp_path / "home"
    path = saved_file(home, PATTERN)
    with launch(home) as sim:
        open_game(sim, home, PATTERN)
        changed(sim, lambda: tap(sim), "filled cell")
        turn(sim, 1)
        changed(sim, lambda: tap(sim), "second filled cell")
        menu(sim, UNDO)
        board = turn(sim, -1)  # back where the cursor starts
        assert sim.close() == 0
    saved = path.read_bytes()
    assert moves(path) == ["F0,0,1,1", "F1,0,1,1"]
    assert position(path) == 2, "the second move is not undone"

    with launch(home, seed="2") as sim:
        assert same(in_game(sim, home, PATTERN), board)
        changed(sim, lambda: tap(sim, BACK), "menu")
        assert path.read_bytes() == saved
        changed(sim, lambda: tap(sim, BACK), "board again")
        menu(sim, UNDO)
        assert saved_moves(sim, home, PATTERN) == ["F0,0,1,1", "F1,0,1,1"]
        assert position(path) == 1
        assert sim.close() == 0


@pytest.mark.parametrize(
    "game,contents,mode",
    [(FLOOD, b"not a saved game\n", 0o644), (PATTERN, b"SAVEFILE:41:Simon", 0)],
    ids=["nonsense", "no-permission"],
)
def test_an_unreadable_save_starts_a_new_game(tmp_path, game, contents, mode):
    if mode == 0 and os.geteuid() == 0:
        pytest.skip("root can read anything")
    home = tmp_path / "home"
    home.mkdir()
    path = saved_file(home, game)
    path.write_bytes(contents)
    path.chmod(mode)
    (home / "current").write_text(GAMES[game][0])
    kept = path.with_name(path.name + ".bad")
    with launch(home) as sim:
        wait_until("new save", lambda: path.exists() and kept.exists())
        wait_picture(sim)
        # The notice goes by itself, and the new game takes a move.
        changed(sim, lambda: tap(sim, BACK), "menu")
        changed(sim, lambda: tap(sim, BACK), "board")
        assert value(path, "GAME") == GAMES[game][1]
        assert moves(path) == []
        assert sim.close() == 0
    kept.chmod(0o644)
    assert kept.read_bytes() == contents


def test_close_saves_and_exits_0_everywhere(tmp_path):
    home = tmp_path / "home"
    path = saved_file(home, PATTERN)

    def close(sim, where):
        started = time.monotonic()
        assert sim.close() == 0, where
        assert time.monotonic() - started < 2, where

    with launch(home) as sim:
        wait_picture(sim)
        close(sim, "in the chooser of a first run")

    with launch(home) as sim:
        open_game(sim, home, PATTERN)
        changed(sim, lambda: tap(sim), "move")
        close(sim, "in a game")
    assert len(moves(path)) == 1, "a close in a game did not save"

    with launch(home) as sim:
        in_game(sim, home, PATTERN)
        changed(sim, lambda: tap(sim), "move")
        changed(sim, lambda: tap(sim, BACK), "menu")
        close(sim, "in the menu")
    assert len(moves(path)) == 2

    for item, where in ((SIZE, "in the sizes"), (CHOOSE, "in the chooser")):
        with launch(home) as sim:
            in_game(sim, home, PATTERN)
            menu(sim, item)
            close(sim, where)
        assert len(moves(path)) == 2, where

    with launch(home) as sim:
        in_game(sim, home, PATTERN)
        changed(sim, lambda: tap(sim), "move")
        sim.visible(False)
        time.sleep(0.3)
        close(sim, "while hidden")
    assert len(moves(path)) == 3

    with launch(home) as sim:
        in_game(sim, home, PATTERN)
        sim.key(SELECT, True)
        wait_for(sim, "mark of a hold", held_mark, timeout=2)
        close(sim, "with Select held")
    assert len(moves(path)) == 3

    # While the notice about a save that cannot be used is shown, there is no
    # game yet to save.
    path.write_bytes(b"not a saved game\n")
    kept = path.with_name(path.name + ".bad")
    with launch(home) as sim:
        wait_until("save to be put aside", kept.exists)
        close(sim, "during a notice")
    assert not path.exists() or moves(path) == []


def test_nothing_is_drawn_while_hidden(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        open_game(sim, home, MINES)
        # The first cell opened starts the clock, which draws every second.
        first = changed(sim, lambda: tap(sim), "open cells")
        second = wait_for(sim, "clock", lambda f: not same(f, first), timeout=3)
        sim.visible(False)
        time.sleep(0.5)
        drawn = sim.frames
        time.sleep(2.0)
        assert sim.frames == drawn, "frames were sent while hidden"
        assert len(moves(saved_file(home, MINES))) == 1, "hiding did not save"
        sim.visible(True)
        wait_for(sim, "clock again", lambda f: not same(f, second), timeout=3)
        assert sim.close() == 0


def test_hiding_with_select_down_is_no_click(tmp_path):
    home = tmp_path / "home"

    def hide_while_down(sim, seconds):
        sim.key(SELECT, True)
        time.sleep(seconds)
        sim.visible(False)
        time.sleep(0.3)
        sim.visible(True)
        sim.key(SELECT, False)
        time.sleep(0.5)

    with launch(home) as sim:
        chooser = wait_picture(sim)
        hide_while_down(sim, 0.1)
        assert current(home) is None, "the chooser took it for a click"
        assert same(sim.latest_frame(), chooser)

        open_game(sim, home, PATTERN)
        hide_while_down(sim, 0.1)
        hide_while_down(sim, 0.8)
        assert not held_mark(sim.latest_frame())
        assert saved_moves(sim, home, PATTERN) == []
        # The button still works.
        changed(sim, lambda: tap(sim), "move")
        assert len(saved_moves(sim, home, PATTERN)) == 1
        assert sim.close() == 0
