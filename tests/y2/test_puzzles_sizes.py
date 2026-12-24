"""Puzzles: the sizes that keep the owner waiting are not offered.

A size is known here by its game and its parameters, as a saved game holds
them, so that a new title or place cannot bring one back.

Build it first: uv run mogrix y2 build puzzles --target host
"""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

import pytest

from mogrix.y2.hostsim import BACK
from mogrix.y2.recipe import prefix_dir
from tests.y2.puzhelpers import (
    GAMES,
    NEW_GAME,
    SIZE,
    app_folder,
    changed,
    in_game,
    launch,
    menu,
    open_game,
    same,
    saved_file,
    tap,
    turn,
    value,
    wait_for,
    wait_picture,
    wait_until,
)
# Importing it adds the later games to GAMES.
from tests.y2.test_puzzles_more import TAP, do, held_in_file

ROOT = Path(__file__).resolve().parents[2]
PUZZLES = ROOT / "targets" / "y2" / "puzzles"
NAMES = [name for name, _ in GAMES]

#: Their worst of 300 boards takes over 2 s on the player
#: (docs/y2/evidence/A7.md).
SLOW = {
    "lightup": ["14x14b20s2d2"],
    "dominosa": ["6de"],
    "palisade": ["15x12n10"],
    "pearl": ["10x10de", "10x10dt", "12x8de", "12x8dt"],
    "tracks": ["15x15dh"],
}
SLOW_BOARDS = [(name, params) for name in SLOW for params in SLOW[name]]

#: Every size that is to be offered, in the menu's order.
OFFERED = {
    name: sizes.split()
    for name, sizes in {
        "net": "5x5 7x7 9x9 11x11 13x11 5x5w 7x7w 9x9w 11x11w 13x11w",
        "mines": "9x9n10 9x9n35",
        "pattern": "10x10",
        "flood": "12x12c6m5 12x12c6m2 12x12c6m0 12x12c3m0 12x12c4m0",
        "lightup": "7x7b20s4d0 7x7b20s4d1 7x7b20s4d2 10x10b20s2d0 "
        "10x10b20s2d1 10x10b20s2d2 14x14b20s2d0 14x14b20s2d1",
        "untangle": "6 10 15 20 25",
        "samegame": "5x5c3s2 10x5c3s2 15x10c3s2 15x10c4s2 20x15c4s2",
        "dominosa": "3dt 4dt 5dt 6dt 4db 5db 6db 7db 8db 9db 6dh",
        "flip": "3x3c 4x4c 5x5c 3x3r 4x4r 5x5r",
        "galaxies": "7x7dn 7x7du 10x10dn 10x10du 15x15dn 15x15du",
        "magnets": "6x5de 6x5dt 6x5dtS 8x7de 8x7dt 8x7dtS 10x9dt 10x9dtS",
        "map": "20x15n30de 20x15n30dn 20x15n30dh 20x15n30du",
        "mosaic": "3x3 5x5 10x10 15x15",
        "palisade": "5x5n5 8x6n6 10x8n8",
        "pearl": "6x6de 6x6dt 8x8de 8x8dt",
        "range": "9x6 12x8 13x9 16x11",
        "rect": "7x7 9x9 11x11 13x13 15x15",
        "signpost": "4x4c 4x4 5x5c 5x5 6x6c 7x7c",
        "singles": "5x5de 5x5dk 6x6de 6x6dk 8x8de 8x8dk 10x10de 10x10dk "
        "12x12de 12x12dk",
        "slant": "5x5de 5x5dh 8x8de 8x8dh 12x10de 12x10dh",
        "tents": "8x8de 8x8dt 10x10de 10x10dt 15x15de 15x15dt",
        "tracks": "8x8de 8x8dt 10x8de 10x8dt 10x10de 10x10dt 10x10dh "
        "15x10de 15x10dt 15x15de 15x15dt",
        "twiddle": "3x3n2r 3x3n2 3x3n2o 4x4n2 4x4n2o 4x4n3 5x5n3 6x6n4",
        "unruly": "8x8dt 8x8de 8x8dn 10x10de 10x10dn 14x14de 14x14dn",
    }.items()
}
#: The size each game with a slow one starts with.
DEFAULT = {
    "lightup": "7x7b20s4d0", "dominosa": "6db", "palisade": "5x5n5",
    "pearl": "8x8dt", "tracks": "8x8dt",
}
#: What makes a move somewhere on a board.
MOVE = {
    "lightup": [TAP], "dominosa": [1, TAP], "palisade": [1, TAP],
    "pearl": [TAP, 1, TAP], "tracks": [TAP],
}
#: Seconds to make a board: the slow ones take some.
LONG = 60


# A board of a size that is not offered cannot be made through the program, so
# the front end and the puzzles are built once more with this about them. It
# also sees what upstream offers before the front end leaves any out.
DRIVER = r"""
#define main puzzles_main
#include "sdlfe.c"
#undef main

static void print_all(const game *g, const char *file,
                      const struct preset_menu *m)
{
    int i;
    for (i = 0; i < m->n_entries; i++)
        if (m->entries[i].params)
            printf("%s %s\n", file,
                   g->encode_params(m->entries[i].params, true));
        else
            print_all(g, file, m->entries[i].submenu);
}

static void put(void *ctx, const void *buf, int len)
{
    fwrite(buf, 1, len, stdout);
}

int main(int argc, char **argv)
{
    int i, ids;
    for (i = 0; i < NGAMES; i++) {
        const game *g = games[i].g;
        if (argc == 2 && !strcmp(argv[1], "upstream")) {
            midend *me = midend_new(fe, g, &sdl_drawing, fe);
            print_all(g, games[i].file, midend_get_presets(me, &ids));
        } else if (argc == 2) {		/* listed */
            const struct slow_size *s;
            for (s = slow_sizes; s < slow_sizes + lenof(slow_sizes); s++)
                if (s->g == g)
                    printf("%s %s\n", games[i].file, s->params);
        } else if (!strcmp(argv[2], games[i].file)) {	/* save GAME PARAMS */
            game_params *p = g->default_params();
            g->decode_params(p, argv[3]);
            fe->game = i;
            fe->me = midend_new(fe, g, &sdl_drawing, fe);
            midend_set_params(fe->me, p);
            midend_new_game(fe->me);
            midend_serialise(fe->me, put, NULL);
        }
    }
    return 0;
}
"""


@pytest.fixture(scope="module")
def driver(tmp_path_factory):
    """Run the driver with these arguments, and give what it says."""
    folder = tmp_path_factory.mktemp("driver")
    prefix = prefix_dir("host")
    source = app_folder() / "src" / "puzzles"
    recipe = (PUZZLES / "recipe.yaml").read_text()
    units = [
        f"{unit}.c"
        for key in ("core", "games")
        for unit in re.search(rf'{key}="([^"]*)"', recipe)[1]
        .replace("\\", " ").split()
    ]
    (folder / "driver.c").write_text(DRIVER)
    subprocess.run(
        ["cc", "-w", "-O1", "-std=gnu99", "-D_FILE_OFFSET_BITS=64",
         "-D_REENTRANT", "-DCOMBINED", "-I.", f"-I{PUZZLES / 'files'}",
         f"-I{prefix / 'include' / 'SDL2'}", str(folder / "driver.c"), *units,
         f"-L{prefix / 'lib'}", f"-Wl,-rpath,{prefix / 'lib'}",
         "-lSDL2_ttf", "-lSDL2", "-lm", "-o", str(folder / "driver")],
        cwd=source, check=True,
    )

    def run(*args) -> str:
        return subprocess.run(
            [folder / "driver", *args], check=True, capture_output=True,
            text=True, env={"PUZZLES_SEED": "1", "PATTERN_DEFAULT": "10x10"},
            timeout=LONG,
        ).stdout

    return run


@pytest.fixture(scope="module")
def saves(driver):
    """A saved game of each slow size."""
    return {
        (name, params): driver("save", name, params)
        for name, params in SLOW_BOARDS
    }


def message_shown(frame: bytes) -> bool:
    """Whether the box that says a puzzle is being made is on the screen."""
    def at(x, y):
        return frame[(y * 480 + x) * 4 :][:3]

    return at(61, 151) == b"\xff\xff\xff" and at(64, 154) == b"\x20\x20\x40"


def make(sim, home, action) -> None:
    """Do what makes a new board, and wait until it is shown."""
    log = Path(home) / "app.log"
    made = log.read_text().count("puzzles: generated in")
    action()
    wait_until(
        "a new board",
        lambda: log.read_text().count("puzzles: generated in") > made,
        LONG,
    )
    wait_for(sim, "the board", lambda f: not message_shown(f), LONG)
    sim.wait_stable(quiet=0.3, timeout=LONG)


def size_rows(sim) -> int:
    """How many rows the Size menu of the open game has."""
    board = sim.latest_frame()
    menu(sim, SIZE)
    first = sim.latest_frame()
    rows = 1
    while True:  # a menu of one row does not change for a click
        sim.wheel(1)
        if same(sim.wait_stable(quiet=0.3, timeout=5), first):
            break
        rows += 1
        assert rows < 30
    changed(sim, lambda: tap(sim, BACK), "game menu again")
    changed(sim, lambda: tap(sim, BACK), "board")
    wait_for(sim, "board as before", lambda f: same(f, board))
    return rows


@pytest.fixture(scope="module")
def offered(tmp_path_factory):
    """Every size the Size menu of a game gives, picked one after another from
    the size the game starts with, which comes first."""
    found = {}

    def walk(name):
        if name not in found:
            home = tmp_path_factory.mktemp(name)
            path = saved_file(home, NAMES.index(name))
            with launch(home) as sim:
                open_game(sim, home, NAMES.index(name))
                start = value(path, "PARAMS")
                picked = []
                for _ in range(size_rows(sim)):
                    menu(sim, SIZE)
                    if len(OFFERED[name]) > 1:
                        turn(sim, 1)  # from the size now played to the next
                    make(sim, home, lambda: tap(sim))
                    picked.append(value(path, "PARAMS"))
                assert sim.close() == 0
            assert picked[-1] == start, "the menu did not come round"
            found[name] = [start, *picked[:-1]]
        return found[name]

    return walk


@pytest.mark.parametrize("name", SLOW)
def test_slow_sizes_are_not_offered(offered, name):
    there = [params for params in SLOW[name] if params in offered(name)]
    assert not there, f"{name}: the size is in the menu: {there}"


@pytest.mark.parametrize("name", NAMES)
def test_all_other_sizes_are_still_offered(offered, name):
    others = [p for p in offered(name) if p not in SLOW.get(name, [])]
    expected = OFFERED[name]
    assert others[0] in expected, f"{name}: a size not known here: {others[0]}"
    at = expected.index(others[0])
    assert others == expected[at:] + expected[:at]


def test_every_listed_size_is_one_upstream_has(driver):
    def lines(what):
        return [tuple(line.split()) for line in driver(what).splitlines()]

    listed = lines("listed")
    assert sorted(listed) == sorted(SLOW_BOARDS)
    gone = set(listed) - set(lines("upstream"))
    assert not gone, f"upstream has no such size: {gone}"


def open_saved(sim, home, name, params) -> bytes:
    board = in_game(sim, home, NAMES.index(name))
    path = saved_file(home, NAMES.index(name))
    assert not path.with_name(path.name + ".bad").exists()
    assert value(path, "PARAMS") == params
    return board


def put_save(home, name, text) -> None:
    home.mkdir()
    saved_file(home, NAMES.index(name)).write_text(text)
    (home / "current").write_text(name)


@pytest.mark.parametrize("name,params", SLOW_BOARDS)
def test_a_saved_board_of_a_slow_size_still_opens(tmp_path, saves, name, params):
    home = tmp_path / "home"
    game = NAMES.index(name)
    path = saved_file(home, game)
    put_save(home, name, saves[name, params])
    with launch(home) as sim:
        open_saved(sim, home, name, params)
        description = value(path, "DESC")
        for _ in range(30):
            do(sim, MOVE[name])
            if held_in_file(sim, home, game):
                break
            turn(sim, 1)
        assert held_in_file(sim, home, game), "no move can be made"
        assert value(path, "DESC") == description

        rows = size_rows(sim)
        assert rows == len(OFFERED[name]), f"{params} is in the menu"
        # The cursor is on the default size: Select picks it.
        menu(sim, SIZE)
        make(sim, home, lambda: tap(sim))
        assert value(path, "PARAMS") == DEFAULT[name]
        # And the menu goes on from there.
        menu(sim, SIZE)
        turn(sim, 1)
        make(sim, home, lambda: tap(sim))
        following = OFFERED[name].index(DEFAULT[name]) + 1
        assert value(path, "PARAMS") == OFFERED[name][following % rows]
        assert sim.close() == 0


@pytest.mark.parametrize("name,params", SLOW_BOARDS)
def test_new_game_on_a_slow_size_uses_the_default(tmp_path, saves, name, params):
    home = tmp_path / "home"
    path = saved_file(home, NAMES.index(name))
    put_save(home, name, saves[name, params])
    with launch(home) as sim:
        open_saved(sim, home, name, params)
        make(sim, home, lambda: menu(sim, NEW_GAME))
        assert value(path, "PARAMS") == DEFAULT[name]
        assert value(path, "CPARAMS") == DEFAULT[name]
        assert sim.close() == 0


def test_new_game_keeps_a_size_that_is_offered(tmp_path):
    home = tmp_path / "home"
    game = NAMES.index("pearl")
    path = saved_file(home, game)
    with launch(home) as sim:
        open_game(sim, home, game)
        menu(sim, SIZE)
        turn(sim, -1)  # from 8x8 Tricky to 8x8 Easy
        make(sim, home, lambda: tap(sim))
        first = value(path, "DESC")
        make(sim, home, lambda: menu(sim, NEW_GAME))
        assert value(path, "PARAMS") == "8x8de"
        assert value(path, "DESC") != first
        assert sim.close() == 0
