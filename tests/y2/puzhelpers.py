"""Driving Puzzles under HostSim, for the tests of the puzzles.

Build it first: uv run mogrix y2 build puzzles --target host

    with launch(tmp_path / "home") as sim:
        wait_picture(sim)                  # the chooser, on a first run
        open_game(sim, tmp_path / "home", PATTERN)
        tap(sim)                           # a click in the first cell
        saved_moves(sim, home, PATTERN)    # ["F0,0,1,1"]

The seed of the random numbers is fixed, so that the same run makes the same
puzzles. The program draws once for every input, so a wheel click is followed
by `turn`, which waits for that picture. What a game holds is read from its
saved file, which the program writes whenever its menu opens.
"""

from __future__ import annotations

import time
from pathlib import Path

from mogrix.y2.hostsim import BACK, SELECT, AppEnded, HostSim
from mogrix.y2.recipe import WORK, prefix_dir

#: The games in the chooser's order: the name of their files, and their own.
GAMES = [
    ("net", "Net"), ("mines", "Mines"), ("pattern", "Pattern"),
    ("flood", "Flood"), ("lightup", "Light Up"), ("untangle", "Untangle"),
    ("samegame", "Same Game"),
]
NET, MINES, PATTERN, FLOOD, LIGHTUP, UNTANGLE, SAMEGAME = range(len(GAMES))

#: The items of a game's menu, in order.
RESUME, NEW_GAME, UNDO, RESTART, SIZE, CHOOSE, QUIT = range(7)

#: Seconds to wait for one thing the program does.
LIMIT = 5.0
_WIDTH, _HEIGHT = 480, 360
_ROW = _WIDTH * 4
# How much a byte may differ between two pictures that count as the same:
# drawing the same thing again can change a smooth edge by one.
_NOISE = 3
# The mark, top right, that says Select has been held long enough.
_ORANGE = bytes((255, 128, 0, 255))


def app_folder() -> Path:
    """The host prefix, which must hold the built program."""
    prefix = prefix_dir("host")
    if not (prefix / "bin" / "puzzles").is_file():
        raise RuntimeError(
            f"Puzzles is not built in {prefix}: run "
            "`uv run mogrix y2 build puzzles --target host`"
        )
    return prefix


def launch(home, seed="1") -> HostSim:
    """Start the program. Use the result in a `with` statement."""
    folder = app_folder()
    return HostSim(
        [folder / "bin" / "puzzles"], home,
        env={"MOGRIX_APP_DIR": str(folder), "PUZZLES_SEED": str(seed)},
    )


def same(first: bytes, second: bytes) -> bool:
    """Whether two pictures show the same."""
    if first == second:
        return True
    for start in range(0, len(first), _ROW):
        a, b = first[start : start + _ROW], second[start : start + _ROW]
        if a != b and any(abs(x - y) > _NOISE for x, y in zip(a, b)):
            return False
    return True


def is_flat(frame: bytes) -> bool:
    return frame == frame[:4] * (len(frame) // 4)


def held_mark(frame: bytes) -> bool:
    """Whether the mark for a held Select is shown."""
    start = (4 * _WIDTH + _WIDTH - 20) * 4
    return frame[start : start + 4] == _ORANGE


def wait_for(sim: HostSim, what: str, ready, timeout=LIMIT) -> bytes:
    """The first picture for which `ready(picture)` is true."""
    end = time.monotonic() + timeout
    try:
        frame = sim.latest_frame()
        while frame is None or not ready(frame):
            left = end - time.monotonic()
            if left <= 0:
                raise TimeoutError(f"not within {timeout} s")
            try:
                frame = sim.wait_frame(min(left, 0.05))
            except TimeoutError:
                # One that came before the wait began is not waited for.
                frame = sim.latest_frame()
        return frame
    except (TimeoutError, AppEnded) as error:
        raise AssertionError(f"no {what}: {error}") from None


def wait_until(what: str, ready, timeout=LIMIT) -> None:
    end = time.monotonic() + timeout
    while not ready():
        assert time.monotonic() < end, f"no {what} within {timeout} s"
        time.sleep(0.02)


def wait_picture(sim: HostSim) -> bytes:
    """The picture, once there is one that is not one flat colour and stays."""
    wait_for(sim, "picture with something on it", lambda f: not is_flat(f))
    return sim.wait_stable(quiet=0.3, timeout=LIMIT)


def changed(sim: HostSim, action, what="change of the picture") -> bytes:
    """Do `action`, and give the first picture that differs from the one now."""
    before = sim.latest_frame()
    assert before is not None, "there is no picture yet"
    action()
    return wait_for(sim, what, lambda frame: not same(frame, before))


def turn(sim: HostSim, clicks: int) -> bytes:
    """Turn the wheel one click at a time. The picture after the last."""
    frame = sim.latest_frame()
    for _ in range(abs(clicks)):
        frame = changed(
            sim, lambda: sim.wheel(1 if clicks > 0 else -1), "move for a click"
        )
    return frame


def tap(sim: HostSim, code=SELECT) -> None:
    """A short press. It ends within the time that would make it a hold."""
    sim.tap(code)


def saved_file(home, game: int) -> Path:
    return Path(home) / f"{GAMES[game][0]}.sav"


def records(path) -> list[tuple[str, str]]:
    """The names and values of a saved game, which is lines of KEY:len:value."""
    found = []
    for line in Path(path).read_text().splitlines():
        key, length, value = line.split(":", 2)
        assert len(value) == int(length), f"a torn line in {path}: {line}"
        found.append((key.strip(), value))
    return found


def value(path, key: str) -> str:
    return dict(records(path))[key]


def moves(path) -> list[str]:
    """The moves in a saved game, those that have been undone too."""
    return [v for k, v in records(path) if k in ("MOVE", "SOLVE", "RESTART")]


def position(path) -> int:
    """Where in its history a saved game is: 1 before the first move."""
    return int(value(path, "STATEPOS"))


def current(home) -> str | None:
    path = Path(home) / "current"
    return path.read_text() if path.exists() else None


def in_game(sim: HostSim, home, game: int) -> bytes:
    """Wait until this game is open and drawn."""
    name = GAMES[game][0]
    wait_until(
        f"{name} to open",
        lambda: current(home) == name and saved_file(home, game).exists(),
    )
    return wait_picture(sim)


def open_game(sim: HostSim, home, game: int) -> bytes:
    """From the chooser of a first run, open a game."""
    wait_picture(sim)
    turn(sim, game)
    tap(sim)
    return in_game(sim, home, game)


def menu(sim: HostSim, item: int) -> None:
    """In a game, open the menu and pick an item."""
    changed(sim, lambda: tap(sim, BACK), "menu")
    turn(sim, item)
    changed(sim, lambda: tap(sim), "answer to the menu item")


def switch_game(sim: HostSim, home, old: int, new: int) -> bytes:
    """From one game, through its menu and the chooser, to another."""
    menu(sim, CHOOSE)  # the chooser, with the old game selected
    turn(sim, new - old)
    tap(sim)
    return in_game(sim, home, new)


def saved_moves(sim: HostSim, home, game: int) -> list[str]:
    """Have the game save by opening its menu, and give the moves it holds."""
    board = sim.latest_frame()
    changed(sim, lambda: tap(sim, BACK), "menu")
    found = moves(saved_file(home, game))
    changed(sim, lambda: tap(sim, BACK), "board again")
    wait_for(sim, "board as before", lambda frame: same(frame, board))
    return found


def wait_end(sim: HostSim) -> int:
    """The exit code of a program that ends by itself."""
    wait_until("end of the program", lambda: sim.returncode is not None)
    return sim.close()


def save_picture(sim: HostSim, name: str, frame=None) -> Path:
    path = WORK / "shots" / "A4" / f"{name}.png"
    path.parent.mkdir(parents=True, exist_ok=True)
    sim.save_png(path, frame)
    return path
