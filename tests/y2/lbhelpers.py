"""Driving LBreakoutHD under HostSim, for the tests of the L tasks.

Build the game first: uv run mogrix y2 build lbreakouthd --target host

    with launch(tmp_path / "home") as sim:
        wait_menu(sim)            # the main menu, its first item selected
        start_level(sim)          # New Game, Start Original Levels
        save_picture(sim, "L5", "level")

A menu item is known by its position: its number of wheel clicks down from the
menu's first item. Separators are not counted, and the wheel skips them. A
menu that has just been entered has its first item selected, and one more click
up from there is its last item. `choose`, `start_level` and `quit_game` rely on
this, so call them only in a menu whose first item is selected: at the start,
or after entering it. A menu that is left with Back, or that a game returns to,
keeps the item that was selected in it.

In a level, the paddle is found by comparing pictures, as the background differs
from level to level. Do it once, early, and keep the result:

    paddle = find_paddle(sim)           # moves it to both walls
    frame = wait_paddle_still(sim)
    left, width = paddle.at(frame)      # screen pixels

After every fade the game throws away all input for up to half a second, and
menu items fade in over about a second. So every function here waits for the
picture to settle before it sends input to a menu. A running game never stands
still: there, wait for a condition with `wait_for_picture`.

A prompt or a message is the game's picture, darkened, with text on it:
`wait_darkened` waits for one. To get to the end of a game without playing
one, write a saved game with one life into HOME (`write_save`), resume it
(`resume_game`) and lose the ball (`lose_ball`). `close_game` closes the game
as the player does.
"""

from __future__ import annotations

import time
from pathlib import Path

from mogrix.y2.hostsim import BACK, SELECT, AppEnded, HostSim
from mogrix.y2.recipe import WORK, prefix_dir

#: Seconds a menu has to stay the same to count as settled.
QUIET = 1.5
#: Seconds to wait for anything the game does.
LIMIT = 30.0

# One pixel in this many is looked at when pictures are compared.
_STEP = 7
# More items than any menu of the game has.
_MOST_ITEMS = 20
# Frames between the two that are compared to see that a game is running.
_APART = 10

_WIDTH = 480
#: The columns between the side walls of a level, where the paddle moves.
FIELD = range(30, 450)
# Rows through the paddle, high enough to miss most of its shadow.
_PADDLE_ROWS = range(333, 340)
# Rows through a ball that lies on the paddle.
_BALL_ROWS = range(322, 329)


def game_prefix() -> Path:
    """The host prefix, which must hold the built game."""
    prefix = prefix_dir("host")
    if not (prefix / "bin" / "lbreakouthd").is_file():
        raise RuntimeError(
            f"LBreakoutHD is not built in {prefix}: run "
            "`uv run mogrix y2 build lbreakouthd --target host`"
        )
    return prefix


def launch(home, app_dir=None) -> HostSim:
    """Start the game. Use the result in a `with` statement.

    `home` is its HOME: a folder that does not exist yet for a first run, or
    the one of an earlier run to keep its settings. `app_dir` is its
    MOGRIX_APP_DIR, a full copy of the app, or else the host prefix.
    """
    app_dir = Path(app_dir) if app_dir else game_prefix()
    return HostSim(
        [app_dir / "bin" / "lbreakouthd"], home,
        env={"MOGRIX_APP_DIR": str(app_dir)},
    )


def is_flat(frame: bytes) -> bool:
    """Whether the whole picture is one colour."""
    return frame == frame[:4] * (len(frame) // 4)


def difference(first: bytes, second: bytes) -> float:
    """The share of the pixels, 0 to 1, that differ. Only some are looked at."""
    a = memoryview(first).cast("I")[::_STEP].tolist()
    b = memoryview(second).cast("I")[::_STEP].tolist()
    return sum(x != y for x, y in zip(a, b)) / len(a)


def wait_for_picture(sim: HostSim, what: str, ready, timeout=LIMIT) -> bytes:
    """The first frame for which `ready(frame)` is true.

    Looks at the newest frame and then at each new one, so `ready` may compare
    with the frames it was given before. `what` names it in the error.
    """
    end = time.monotonic() + timeout
    try:
        frame = sim.latest_frame()
        while True:
            if frame is not None and ready(frame):
                return frame
            left = end - time.monotonic()
            if left <= 0:
                raise TimeoutError(f"not within {timeout} s")
            frame = sim.wait_frame(left)
    except (TimeoutError, AppEnded) as error:
        raise AssertionError(f"no {what}: {error}") from None


def wait_first_picture(sim: HostSim, timeout=LIMIT) -> bytes:
    """The first frame that is not one flat colour."""
    return wait_for_picture(
        sim, "first frame", lambda frame: not is_flat(frame), timeout
    )


def wait_menu(sim: HostSim) -> bytes:
    """The picture of a menu, once it has settled and takes input."""
    wait_first_picture(sim)
    return sim.wait_stable(quiet=QUIET, timeout=LIMIT)


def turn(sim: HostSim, clicks: int) -> bytes:
    """Turn the wheel in a menu, clockwise (down) positive. The new picture."""
    wait_menu(sim)
    sim.wheel(clicks)
    return wait_menu(sim)


def select(sim: HostSim) -> None:
    """Press Select on the menu item that is selected, once the menu takes it."""
    wait_menu(sim)
    sim.tap(SELECT)


def back(sim: HostSim) -> None:
    """Press Back in a menu."""
    wait_menu(sim)
    sim.tap(BACK)


def choose(sim: HostSim, position: int) -> None:
    """Select the item `position` clicks below the first, which is selected.

    A `position` of -1 is the last item.
    """
    if position:
        turn(sim, position)  # which leaves the menu settled
        sim.tap(SELECT)
    else:
        select(sim)


def count_items(sim: HostSim) -> int:
    """The number of items the wheel stops at in the menu that is shown.

    Turns clockwise until the picture repeats, which leaves the item that was
    selected before still selected.
    """
    first = wait_menu(sim)
    for count in range(1, _MOST_ITEMS + 1):
        if turn(sim, 1) == first:
            return count
    raise AssertionError(f"the menu has over {_MOST_ITEMS} items")


def wait_playing(sim: HostSim, menu: bytes) -> bytes:
    """Wait until the level that was started from `menu` can be played.

    While the menu fades out and the level fades in, the whole picture changes
    from frame to frame. A running game changes only here and there, so it can
    be played once frames that are ten apart are nearly the same, and unlike
    the menu.
    """
    seen: list[bytes] = []

    def ready(frame):
        seen.append(frame)
        del seen[: -_APART - 1]
        return (
            len(seen) > _APART
            and not is_flat(frame)
            and difference(seen[0], frame) < 0.1
            and difference(menu, frame) > 0.3
        )

    return wait_for_picture(sim, "running level", ready)


def start_level(sim: HostSim) -> bytes:
    """From the main menu, start the original levels. A picture of the game."""
    choose(sim, 0)  # New Game
    menu = wait_menu(sim)
    sim.tap(SELECT)  # Start Original Levels, the first item
    return wait_playing(sim, menu)


def _pixel(frame: bytes, x: int, y: int) -> bytes:
    start = (y * _WIDTH + x) * 4
    return frame[start : start + 4]


def _rows(frame: bytes, rows: range) -> bytes:
    return frame[rows.start * _WIDTH * 4 : rows.stop * _WIDTH * 4]


class Paddle:
    """The paddle of one level, and the ball lying on it.

    `background` holds the level's picture without them, by position.
    """

    def __init__(self, background: dict[tuple[int, int], bytes]):
        self._background = background

    def _columns(self, frame: bytes, rows: range) -> list[int]:
        """The columns of the field in which these rows are not background."""
        return [
            x for x in FIELD
            if any(_pixel(frame, x, y) != self._background[x, y] for y in rows)
        ]

    def at(self, frame: bytes) -> tuple[int, int]:
        """The paddle's left edge and its width, with a few pixels of shadow."""
        columns = self._columns(frame, _PADDLE_ROWS)
        assert columns, "no paddle in the picture"
        return columns[0], columns[-1] - columns[0] + 1

    def left(self, frame: bytes) -> int:
        return self.at(frame)[0]

    def ball(self, frame: bytes) -> list[int]:
        """The columns in which there is something just above the paddle."""
        return self._columns(frame, _BALL_ROWS)


def wait_paddle_still(sim: HostSim) -> bytes:
    """A frame of a level after ten in which the paddle's rows did not change."""
    seen: list[bytes] = []

    def ready(frame):
        seen.append(_rows(frame, _PADDLE_ROWS))
        del seen[:-_APART]
        return len(seen) == _APART and len(set(seen)) == 1

    return wait_for_picture(sim, "paddle at rest", ready)


def move_paddle(sim: HostSim, clicks: int) -> bytes:
    """Turn the wheel in a level, clockwise (right) positive. The new picture."""
    sim.wheel(clicks)
    return wait_paddle_still(sim)


#: Seconds that are clearly more than the game's driver remembers a click.
PAUSE = 0.25
#: Seconds between the clicks of a fast spin.
_SPIN = 0.045


def turn_paddle_slowly(sim: HostSim, clicks: int) -> bytes:
    """As `move_paddle`, but no click counts for more than one: at most two at
    a time, each time after a pause."""
    frame = None
    while clicks:
        step = max(-2, min(clicks, 2))
        time.sleep(PAUSE)
        frame = move_paddle(sim, step)
        clicks -= step
    return frame


def spin_paddle(sim: HostSim, clicks: int) -> bytes:
    """As `move_paddle`, but a fast spin: a click at a time, about every 45 ms,
    without waiting for pictures. The picture after it."""
    start = time.monotonic()
    for number in range(abs(clicks)):
        time.sleep(max(0.0, start + number * _SPIN - time.monotonic()))
        sim.wheel(1 if clicks > 0 else -1)
    return wait_paddle_still(sim)


def find_paddle(sim: HostSim) -> Paddle:
    """Learn a level's background, by moving the paddle to both walls.

    Call it in a level that has just started, before the ball is fired: three
    pictures with the paddle in places that do not overlap give the background,
    as the middle one of the three values of each pixel. The paddle is left at
    the right wall.
    """
    first = wait_paddle_still(sim)
    left = move_paddle(sim, -100)
    right = move_paddle(sim, 100)
    background = {
        (x, y): sorted(_pixel(f, x, y) for f in (first, left, right))[1]
        for y in (*_BALL_ROWS, *_PADDLE_ROWS)
        for x in FIELD
    }
    paddle = Paddle(background)
    places = [paddle.left(frame) for frame in (left, first, right)]
    assert places == sorted(set(places)), f"the wheel did not move it: {places}"
    return paddle


def quit_game(sim: HostSim) -> None:
    """From the main menu, choose Quit, its last item, and wait for the end.

    The game saves its settings and high scores only when it ends this way.
    """
    choose(sim, -1)
    end = time.monotonic() + LIMIT
    while sim.returncode is None:
        assert time.monotonic() < end, "the game did not end after Quit"
        time.sleep(0.02)
    code = sim.close()
    log = sim.log_path.read_text(errors="replace")
    assert code == 0, f"exit code {code}\n{log}"


def config_path(home) -> Path:
    return Path(home) / ".lbreakouthd" / "lbreakouthd.conf"


def read_config(home) -> dict[str, str]:
    """The settings the game wrote under `home`, as text by name."""
    lines = config_path(home).read_text().splitlines()
    return dict(line.split("=", 1) for line in lines)


def save_picture(sim: HostSim, task: str, name: str, frame=None) -> Path:
    """Write the frame, or else the newest, to shots/<task>/<name>.png."""
    path = WORK / "shots" / task / f"{name}.png"
    path.parent.mkdir(parents=True, exist_ok=True)
    sim.save_png(path, frame)
    return path


#: The levels that the game comes with.
ORIGINAL = "LBreakoutHD"
#: The position of Resume Game in the main menu, and Hard in the difficulties.
_RESUME, _HARD = 1, 4
#: Seconds the player gives an app to exit after CLOSE.
CLOSE_LIMIT = 2.0


def brightness(frame: bytes) -> float:
    """The average of the green of some of the pixels, 0 to 255."""
    greens = frame[1 :: 4 * _STEP]
    return sum(greens) / len(greens)


def lose_ball(sim: HostSim, level: bytes, ready, timeout=60.0) -> bytes:
    """Fire the ball and leave the paddle where it is, until `ready`.

    `level` is a picture of the level. `ready(dark, still)` is asked about
    each frame: how bright it is, as a share of the level's, and for how many
    seconds it has not changed. The ball is fired again whenever a bright
    picture stands still, as then it lies on the paddle: it can have stuck
    there, or be the next one, after a life that was won and one lost.
    """
    normal = brightness(level)
    sim.tap(SELECT)
    end = time.monotonic() + timeout
    last, since = None, time.monotonic()
    while True:
        frame = sim.wait_frame()
        now = time.monotonic()
        if frame != last:
            last, since = frame, now
        dark, still = brightness(frame) / normal, now - since
        if ready(dark, still):
            return frame
        assert now < end, "the ball was not lost in time"
        if dark > 0.6 and still > 1.5:
            sim.tap(SELECT)
            since = time.monotonic()


def at_a_prompt(dark: float, still: float) -> bool:
    """For `lose_ball`: a prompt or a message is shown."""
    return 0 < dark < 0.5 and still > 0.5


def wait_darkened(sim: HostSim, level: bytes, timeout=10.0) -> bytes:
    """A prompt or message, shown over the level of which `level` is a picture."""
    normal = brightness(level)
    last, since = None, time.monotonic()

    def ready(frame):
        nonlocal last, since
        if frame != last:
            last, since = frame, time.monotonic()
        return at_a_prompt(brightness(frame) / normal, time.monotonic() - since)

    return wait_for_picture(sim, "prompt or message", ready, timeout)


def press_back(sim: HostSim) -> None:
    """Back as the player sends it: down and up at once, when it is let go."""
    sim.key(BACK, True)
    sim.key(BACK, False)


def turn_without_a_pause(sim: HostSim, seconds: float) -> int:
    """Turn the wheel faster than any game can follow. The pictures drawn.

    Every message is two hundred events, so a menu always has more waiting.
    """
    first, clicks = sim.frames, 100
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        sim.wheel(clicks)
        clicks = -clicks
        time.sleep(0.001)
    return sim.frames - first


def close_game(sim: HostSim, moment: str) -> float:
    """Close the game, which must end by itself in time. The seconds it took."""
    started = time.monotonic()
    code = sim.close()
    seconds = time.monotonic() - started
    log = sim.log_path.read_text(errors="replace")
    assert code == 0, f"close at {moment}: exit code {code}\n{log}"
    assert seconds < CLOSE_LIMIT, f"close at {moment} took {seconds:.2f} s"
    print(f"close at {moment}: {seconds:.3f} s")
    return seconds


def save_path(home) -> Path:
    """The saved game."""
    return Path(home) / ".lbreakouthd" / "lbreakouthd.sav"


def write_save(home, *, levelset=ORIGINAL, level=0, score=0, lives=1) -> None:
    """Write a saved game of one player on Hard, for Resume Game."""
    path = save_path(home)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        f"levelset={levelset}\ndifficulty={_HARD}\ncurplayer=0\nplayers=1\n"
        f"player0 {{\n\tname=Player\n\tlevel={level}\n"
        f"\tscore={score}\n\tlives={lives}\n}}\n"
    )


def read_save(home) -> dict[str, str]:
    """The saved game's values by name, those of its one player too."""
    lines = save_path(home).read_text().splitlines()
    return dict(line.strip().split("=", 1) for line in lines if "=" in line)


def chart_path(home) -> Path:
    return Path(home) / ".lbreakouthd" / "lbreakouthd.hscr"


def write_chart(home, levelset=ORIGINAL, score=-1) -> None:
    """A high score chart whose ten entries are all so low that any score fits."""
    path = chart_path(home)
    path.parent.mkdir(parents=True, exist_ok=True)
    entries = "".join(
        f"\tentry{i}{{\n\t\tname=Low\n\t\tlevel=0\n\t\tscore={score}\n\t}}\n"
        for i in range(10)
    )
    path.write_text(f"chartnum=1\nchart0{{\n\tname={levelset}\n{entries}}}\n")


def chart_scores(home, name="Player") -> list[int]:
    """The scores that `name` has in the high score charts."""
    scores, found = [], False
    for line in chart_path(home).read_text().splitlines():
        key, _, value = line.strip().partition("=")
        if key == "name":
            found = value == name
        elif key == "score" and found:
            scores.append(int(value))
    return scores


def resume_game(sim: HostSim) -> bytes:
    """From the main menu, choose Resume Game. A picture of the level."""
    wait_menu(sim)
    menu = turn(sim, _RESUME)
    sim.tap(SELECT)
    return wait_playing(sim, menu)
