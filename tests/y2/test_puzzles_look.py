"""Puzzles seen on a 2.4 inch screen: the cursor, the lines, the clues and the
status line, and how often the program wakes.

Build it first: uv run mogrix y2 build puzzles --target host
"""

from __future__ import annotations

import hashlib
import re
import time
from pathlib import Path

import pytest

from mogrix.y2.hostsim import BACK, SELECT
from tests.y2.puzhelpers import (
    FLOOD,
    GAMES,
    LIGHTUP,
    MINES,
    NET,
    PATTERN,
    SAMEGAME,
    SIZE,
    UNTANGLE,
    changed,
    current,
    in_game,
    launch,
    menu,
    moves,
    open_game,
    same,
    saved_file,
    saved_moves,
    switch_game,
    tap,
    turn,
    value,
    wait_picture,
    wait_until,
)

WIDTH, HEIGHT, BAR = 480, 360, 24
# The games with a status line.
STATUS = (NET, MINES, FLOOD, SAMEGAME)
GRIDS = (NET, MINES, PATTERN, FLOOD, LIGHTUP, SAMEGAME)


def pixel(frame, x, y):
    at = (y * WIDTH + x) * 4
    return frame[at : at + 3]


def luminance(colour):
    """Relative luminance, as WCAG 2 defines it."""
    parts = [
        v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4
        for v in (byte / 255 for byte in colour)
    ]
    return 0.2126 * parts[0] + 0.7152 * parts[1] + 0.0722 * parts[2]


def contrast(first, second):
    low, high = sorted((luminance(first), luminance(second)))
    return (high + 0.05) / (low + 0.05)


def bands(frame, other, line):
    """The colours of the bands on a line of points that could be a cursor:
    at least 2 px wide, 3 to 1 to the pixel on either side, and not in the
    picture `other`, where the cursor is elsewhere."""
    seen = [
        (pixel(frame, x, y), pixel(other, x, y))
        if 0 <= x < WIDTH and 0 <= y < HEIGHT else (None, None)
        for x, y in line
    ]
    found, start = set(), 0
    for end in range(1, len(seen) + 1):
        if end < len(seen) and seen[end][0] == seen[start][0]:
            continue
        colour = seen[start][0]
        if (colour and end - start >= 2 and start > 0 and end < len(seen)
                and all(old != colour for _, old in seen[start:end])
                and all(n and contrast(colour, n) >= 3
                        for n in (seen[start - 1][0], seen[end][0]))):
            found.add(colour)
        start = end
    return found


def cell_frame(frame, other, rect, where):
    """The colours of a frame that goes all round the cell `rect`."""
    left, top, size = rect
    common = None
    span = range(-10, 10)  # from outside the cell to inside it
    for along in range(size * 3 // 10, size * 7 // 10 + 1, 2):
        sides = {
            "left": [(left + d, top + along) for d in span],
            "right": [(left + size - 1 - d, top + along) for d in span],
            "top": [(left + along, top + d) for d in span],
            "bottom": [(left + along, top + size - 1 - d) for d in span],
        }
        for side, line in sides.items():
            found = bands(frame, other, line)
            common = found if common is None else common & found
            assert common, (
                f"{where}: no frame 2 px wide with 3:1 contrast at the "
                f"{side} of the cell at {rect}"
            )
    return common


def shape(home, game):
    """The width and height in cells, from the saved game."""
    w, h = re.match(r"(\d+)x(\d+)", value(saved_file(home, game), "PARAMS")).groups()
    return int(w), int(h)


def cells(home, game):
    """A function giving (left, top, size) on the screen of the cell x, y."""
    log = (Path(home) / "app.log").read_text()
    sizes = re.findall(rf"puzzles: {GAMES[game][0]} (\d+)x(\d+) tile (\d+)", log)
    width, height, tile = (int(v) for v in sizes[-1])
    w, h = shape(home, game)
    ox = (WIDTH - width) // 2
    oy = (HEIGHT - (BAR if game in STATUS else 0) - height) // 2
    size = tile
    if game == PATTERN:  # the clues are to the left and above
        x0 = 3 * tile // 4 + tile // 2 + tile * (w // 5 + 2)
        y0 = 3 * tile // 4 + tile // 2 + tile * (h // 5 + 2)
    elif game == SAMEGAME:  # the gap between cells is no part of one
        size = tile - (tile + 8) // 16
        x0 = (width - (tile * w - (tile - size))) // 2
        y0 = (height - (tile * h - (tile - size))) // 2
    else:
        x0, y0 = (width - tile * w) // 2, (height - tile * h) // 2
    return lambda x, y: (ox + x0 + tile * x, oy + y0 + tile * y, size)


class Board:
    """The cursor of a new grid game, moved and followed."""

    def __init__(self, sim, home, game):
        self.sim, self.game = sim, game
        self.w, self.h = shape(home, game)
        self.rect = cells(home, game)
        # Net starts in the middle, the others in the first cell.
        self.at = (self.w // 2, self.h // 2) if game == NET else (0, 0)

    def go(self, x, y):
        """Move the cursor to the cell x, y; the picture then."""
        if y != self.at[1]:
            self.sim.key(SELECT, True)
            turn(self.sim, y - self.at[1])
            self.sim.key(SELECT, False)
        turn(self.sim, x - self.at[0])
        self.at = (x, y)
        return self.sim.latest_frame()

    def walk(self):
        """One click on, along the rows."""
        frame = turn(self.sim, 1)
        x, y = self.at
        self.at = (x + 1, y) if x + 1 < self.w else (0, y + 1)
        return frame


def sizes(sim, home, game):
    """Every size offered for the open game, one after another, each as a new
    game. Yields its number in the Size menu."""
    yield 0
    board = sim.latest_frame()
    menu(sim, SIZE)
    first = sim.latest_frame()
    count = 1
    while True:  # a menu of one item does not change for a click
        sim.wheel(1)
        if same(sim.wait_stable(quiet=0.2, timeout=5), first):
            break
        count += 1
        assert count < 30
    changed(sim, lambda: tap(sim, BACK), "game menu again")
    changed(sim, lambda: tap(sim, BACK), "board")
    wait_until("board as before", lambda: same(sim.latest_frame(), board))
    for _ in range(count - 1):
        menu(sim, SIZE)
        turn(sim, 1)  # the menu starts at the size now played
        before = value(saved_file(home, game), "PARAMS")
        tap(sim)
        wait_until(
            "a new size",
            lambda: value(saved_file(home, game), "PARAMS") != before,
        )
        wait_picture(sim)
        yield _ + 1


def check_board(sim, home, game, every_cell):
    board = Board(sim, home, game)
    w, h = board.w, board.h
    where = f"{GAMES[game][1]} {w}x{h}"
    first = board.go(0, 0)
    last = board.go(w - 1, h - 1)
    if every_cell:
        board.go(0, 0)
        for k in range(w * h):
            x, y = k % w, k // w
            frame = board.walk() if k else sim.latest_frame()
            other = last if x + y < (w + h) // 2 - 1 else first
            cell_frame(frame, other, board.rect(x, y), f"{where} at {x},{y}")
    else:
        for x, y in ((w - 1, h - 1), (0, h - 1), (w // 2, h // 2),
                     (w - 1, 0), (1, 1), (0, 0)):
            frame = board.go(x, y)
            other = last if x + y < (w + h) // 2 - 1 else first
            found = cell_frame(frame, other, board.rect(x, y), f"{where} at {x},{y}")
            left, top, size = board.rect(x, y)
            middle = {
                pixel(frame, left + i, top + j)
                for i in range(size // 4, size - size // 4)
                for j in range(size // 4, size - size // 4)
            }
            assert not found <= middle, f"{where}: the frame covers the cell"
    board.go(0, 0)


def blobs(frame, colour=b"\x00\x00\xff"):
    """The discs of one colour: (centre x, centre y, width) of each."""
    want = colour + b"\xff"
    left = set()
    at = frame.find(want)
    while at >= 0:
        if at % 4 == 0:
            left.add(((at // 4) % WIDTH, at // 4 // WIDTH))
        at = frame.find(want, at + 1)
    found = []
    while left:
        todo = [left.pop()]
        xs, ys = [], []
        while todo:
            x, y = todo.pop()
            xs.append(x)
            ys.append(y)
            for n in ((x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)):
                if n in left:
                    left.remove(n)
                    todo.append(n)
        if len(xs) > 20:
            found.append(((min(xs) + max(xs)) // 2, (min(ys) + max(ys)) // 2,
                          max(xs) - min(xs) + 1))
    return found


def near(a, b, limit=8):
    return abs(a[0] - b[0]) <= limit and abs(a[1] - b[1]) <= limit


def untangle_points(sim):
    """Turn round all the points. For each click: the picture, and the centre
    of the point the cursor is on, which is the one that is not blue."""
    pictures = [turn(sim, 1)]
    while True:
        frame = turn(sim, 1)
        if same(frame, pictures[0]):
            break
        pictures.append(frame)
        assert len(pictures) <= 30, "the wheel does not come round"
    points = []
    for frame in pictures:
        for blob in blobs(frame):
            if not any(near(blob, p) for p in points):
                points.append(blob[:2])
    focused = []
    for frame in pictures:
        seen = blobs(frame)
        missing = [p for p in points if not any(near(b, p, 3) for b in seen)]
        assert len(missing) >= 1, "no point has the cursor"
        focused.append(missing[0])
    return pictures, points, focused


def ring(frame, other, centre, where):
    x, y = centre
    common = None
    for dx, dy in ((1, 0), (-1, 0), (0, 1), (0, -1)):
        line = [(x + dx * r, y + dy * r) for r in range(30, 3, -1)]
        found = bands(frame, other, line)
        common = found if common is None else common & found
        assert common, (
            f"{where}: no ring 2 px wide with 3:1 contrast round the point "
            f"at {centre}, towards {dx},{dy}"
        )
    return common


def test_the_cursor_stands_out(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        previous = None
        for game in GRIDS:
            if previous is None:
                open_game(sim, home, game)
            else:
                switch_game(sim, home, previous, game)
            previous = game
            for index in sizes(sim, home, game):
                check_board(sim, home, game, every_cell=index == 0)
            assert saved_moves(sim, home, game) == []

        switch_game(sim, home, previous, UNTANGLE)
        for _ in sizes(sim, home, UNTANGLE):
            pictures, points, focused = untangle_points(sim)
            for i, frame in enumerate(pictures):
                other = max(
                    range(len(pictures)),
                    key=lambda j: (focused[j][0] - focused[i][0]) ** 2
                    + (focused[j][1] - focused[i][1]) ** 2,
                )
                ring(frame, pictures[other], focused[i],
                     f"Untangle with {len(pictures)} points")
        assert sim.close() == 0


def test_the_cursor_leaves_no_trace(tmp_path):
    home = tmp_path / "home"

    def region(frame, rect):
        left, top, size = rect
        return [
            pixel(frame, x, y)
            for y in range(max(0, top - 8), min(HEIGHT - BAR, top + size + 8))
            for x in range(max(0, left - 8), min(WIDTH, left + size + 8))
        ]

    with launch(home) as sim:
        previous = None
        for game in (NET, FLOOD, SAMEGAME, LIGHTUP):
            if previous is None:
                open_game(sim, home, game)
            else:
                switch_game(sim, home, previous, game)
            previous = game
            board = Board(sim, home, game)
            corners = [(0, 0), (board.w - 1, 0), (board.w - 1, board.h - 1)]
            a, b, c = ((board.go(*at), board.rect(*at)) for at in corners)
            again = board.go(*corners[0])
            cell_frame(a[0], c[0], a[1], f"{GAMES[game][1]} at the first cell")
            assert region(b[0], a[1]) == region(c[0], a[1]), (
                f"{GAMES[game][1]}: something of the cursor stayed behind"
            )
            assert same(again, a[0])
        assert sim.close() == 0


def dark(frame, x, y):
    return luminance(pixel(frame, x, y)) < 0.1


def test_untangle_lines_and_points_are_thick(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        open_game(sim, home, UNTANGLE)
        turn(sim, 1)
        frame = sim.wait_stable(quiet=0.3, timeout=5)
        points = blobs(frame)
        assert len(points) >= 8
        assert min(width for _, _, width in points) >= 18, (
            f"points are small: {sorted(w for _, _, w in points)} px"
        )
        # How wide each dark pixel's line is: the shorter of its two runs.
        widths = []
        for y in range(2, HEIGHT - 2, 3):
            for x in range(70, WIDTH - 70):
                if not dark(frame, x, y) or any(
                        near((x, y), p, 22) for p in points):
                    continue
                runs = []
                for dx, dy in ((1, 0), (0, 1)):
                    run = 1
                    for way in (1, -1):
                        step = 1
                        while run < 12 and dark(
                            frame,
                            min(WIDTH - 1, max(0, x + way * step * dx)),
                            min(HEIGHT - 1, max(0, y + way * step * dy)),
                        ):
                            run += 1
                            step += 1
                    runs.append(run)
                widths.append(min(runs))
        assert widths, "no lines"
        widths.sort()
        assert widths[len(widths) // 4] >= 3, (
            f"lines are thin: median {widths[len(widths) // 2]} px"
        )
        assert sim.close() == 0


def test_pattern_clues_are_big(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        open_game(sim, home, PATTERN)
        frame = turn(sim, 1)
        rect = cells(home, PATTERN)
        left, top, _ = rect(0, 0)
        heights = []
        # The clues beside each row: the height of the dark or grey ink.
        for row in range(10):
            _, y0, size = rect(0, row)
            ink = [
                y for y in range(y0, y0 + size)
                if any(luminance(pixel(frame, x, y)) < 0.3
                       for x in range(0, left - 14))
            ]
            if ink:
                heights.append(max(ink) - min(ink) + 1)
        assert heights and min(heights) >= 15, f"row clues are {heights} px high"
        assert sim.close() == 0


# The layout of a Mines board is kept obfuscated, as misc.c has it.
def mine_layout(desc: str, bits: int) -> list[bool]:
    text = desc.split(",")[-1]
    assert text.startswith("m")
    data = bytearray.fromhex(text[1:] + "0" * (len(text[1:]) % 2))
    half = len(data) // 2

    def mask(seed, target):
        stream, count = b"", 0
        while len(stream) < len(target):
            stream += hashlib.sha1(bytes(seed) + str(count).encode()).digest()
            count += 1
        return bytearray(a ^ b for a, b in zip(target, stream))

    data[half:] = mask(data[:half], data[half:])
    if bits % 8:
        data[bits // 8] &= (0xFF00 >> (bits % 8)) & 0xFF
    data[:half] = mask(data[half:], data[:half])
    return [bool(data[i // 8] & (0x80 >> (i % 8))) for i in range(bits)]


def started_mines(home) -> tuple[list[str], list[bool]]:
    """A game of Mines with its first cell opened, as saved, and its mines."""
    with launch(home) as sim:
        open_game(sim, home, MINES)
        changed(sim, lambda: tap(sim), "open cells")
        assert sim.close() == 0
    path = saved_file(home, MINES)
    layout = mine_layout(value(path, "DESC"), 81)
    assert sum(layout) == 10
    return path.read_text().splitlines(), layout


def record(key, text):
    return f"{key:<8}:{len(text)}:{text}"


def test_the_status_line_is_never_cut_off(tmp_path):
    lines, layout = started_mines(tmp_path / "home")

    def around(i):
        return [
            y * 9 + x
            for y in range(max(0, i // 9 - 1), min(9, i // 9 + 2))
            for x in range(max(0, i % 9 - 1), min(9, i % 9 + 2))
            if y * 9 + x != i
        ]

    # All safe cells but one are opened and all mines but one flagged, which
    # makes the longest thing Mines says. The cell left closed touches no
    # cell that would open it.
    last = next(
        i for i in range(1, 81)
        if not layout[i]
        and all(layout[n] or any(layout[m] for m in around(n)) for n in around(i))
    )
    made = [f"O{i % 9},{i // 9}" for i in range(81) if not layout[i] and i != last]
    made += [f"F{i % 9},{i // 9}" for i in range(81) if layout[i]][:-1]

    shown = []
    for deaths in (1, 2):
        home = tmp_path / f"deaths{deaths}"
        home.mkdir()
        kept = [
            line for line in lines
            if line.split(":")[0].strip() not in (
                "UI", "TIME", "NSTATES", "STATEPOS", "MOVE")
        ]
        count = str(len(made) + 1)
        kept += [
            record("UI", f"D{deaths}"), record("TIME", "754"),
            record("NSTATES", count), record("STATEPOS", count),
            *(record("MOVE", move) for move in made),
        ]
        saved_file(home, MINES).write_text("\n".join(kept) + "\n")
        (home / "current").write_text("mines")
        with launch(home) as sim:
            frame = in_game(sim, home, MINES)
            assert not saved_file(home, MINES).with_name("mines.sav.bad").exists()
            shown.append(frame[(HEIGHT - BAR) * WIDTH * 4 :])
            assert sim.close() == 0
    bar = shown[0]
    background = bar[:4]
    for y in range(BAR):
        for x in range(WIDTH - 4, WIDTH):
            at = (y * WIDTH + x) * 4
            assert bar[at : at + 4] == background, "the status line is cut off"
    assert not same(shown[0], shown[1]), (
        "the status line is cut off: the number of deaths, at its end, "
        "is not to be seen"
    )


def wakeups(pid) -> int:
    """How often the threads of a process have gone to sleep, and so woken."""
    total = 0
    for task in Path(f"/proc/{pid}/task").iterdir():
        text = (task / "status").read_text()
        total += int(re.search(r"^voluntary_ctxt_switches:\s+(\d+)", text, re.M)[1])
    return total


def rate(sim, seconds=3.0) -> float:
    before = wakeups(sim.pid)
    time.sleep(seconds)
    return (wakeups(sim.pid) - before) / seconds


def test_mines_clock_wakes_once_a_second(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        wait_picture(sim)
        time.sleep(0.5)
        assert rate(sim) == 0, "it wakes by itself in the chooser"
        open_game(sim, home, NET)
        time.sleep(0.5)
        assert rate(sim) == 0, "it wakes by itself with nothing to do"
        # Hidden, it saves, and each wait for the disk counts as a wakeup. The
        # last file it writes is the one that names the game.
        last = home / "current"
        saved = last.stat().st_mtime_ns
        sim.visible(False)
        wait_until("save", lambda: last.stat().st_mtime_ns != saved)
        time.sleep(0.5)
        assert rate(sim) == 0, "it wakes by itself while hidden"
        sim.visible(True)

        # A turning tile is still drawn in many steps, and then all is quiet.
        time.sleep(0.5)
        drawn = sim.frames
        tap(sim)
        time.sleep(0.8)
        assert sim.frames - drawn >= 4, "the turn of a tile is not animated"
        assert rate(sim, 2) == 0, "it wakes on after an animation"

        switch_game(sim, home, NET, MINES)
        opened = time.monotonic()
        changed(sim, lambda: tap(sim), "open cells")
        time.sleep(0.3)
        drawn = sim.frames
        per_second = rate(sim, 4)
        assert 3 <= sim.frames - drawn <= 5, "the clock does not go each second"
        # The clock, and the picture's buffer coming back.
        assert per_second <= 3, f"{per_second} wakeups a second with the clock"
        # Time between wakeups counts in full.
        for _ in range(3):
            time.sleep(0.45)
            turn(sim, 1)
        ran = time.monotonic() - opened
        assert sim.close() == 0
    counted = float(value(saved_file(home, MINES), "TIME"))
    assert abs(counted - ran) < 0.5, f"the clock counted {counted} of {ran} s"


def test_wheel_visits_and_moves_untangle_points(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        open_game(sim, home, UNTANGLE)
        count = int(value(saved_file(home, UNTANGLE), "PARAMS"))
        pictures, points, focused = untangle_points(sim)
        assert len(pictures) == count == len(points)
        assert len(set(focused)) == count, "not every point is visited once"
        start = sim.latest_frame()
        ring(start, pictures[len(pictures) // 2], focused[0], "the first point")

        carried = changed(sim, lambda: tap(sim), "point picked up")
        moved = turn(sim, 2)
        assert not same(moved, carried), "the point does not move"
        changed(sim, lambda: tap(sim), "point put down")
        made = saved_moves(sim, home, UNTANGLE)
        assert len(made) == 1 and made[0].startswith("P"), made
        dropped = sim.latest_frame()
        (x, y) = focused[0]
        assert any(
            _has_ring(dropped, start, (x + dx, y))
            for dx in range(-90, 91) if abs(dx) > 25 and 40 < x + dx < WIDTH - 40
        ), "the ring did not go with the point"
        assert sim.close() == 0


def _has_ring(frame, other, centre):
    try:
        ring(frame, other, centre, "")
    except AssertionError:
        return False
    return True


def test_the_cursor_is_where_it_was_after_a_restart(tmp_path):
    home = tmp_path / "home"

    def reopen(game, board, what):
        with launch(home, seed="2") as sim:
            assert same(in_game(sim, home, game), board), f"{what}: cursor moved"
            assert sim.close() == 0

    previous = None
    for game in (NET, MINES, PATTERN, FLOOD, LIGHTUP, UNTANGLE, SAMEGAME):
        with launch(home) as sim:
            if previous is None:
                open_game(sim, home, game)
            else:
                in_game(sim, home, previous)
                switch_game(sim, home, previous, game)
            previous = game
            board = turn(sim, 3)
            if game not in (UNTANGLE,):
                sim.key(SELECT, True)
                board = turn(sim, 2)
                sim.key(SELECT, False)
            assert sim.close() == 0
        reopen(game, board, GAMES[game][1])

    # A board of Mines on which a mine was stepped on takes no cursor keys.
    lost = tmp_path / "lost"
    _, layout = started_mines(lost)
    mine = next(i for i in range(9, 81) if layout[i])
    with launch(lost) as sim:
        in_game(sim, lost, MINES)
        sim.key(SELECT, True)
        turn(sim, mine // 9)
        sim.key(SELECT, False)
        turn(sim, mine % 9)
        changed(sim, lambda: tap(sim), "the mine")
        board = sim.wait_stable(quiet=0.5, timeout=5)
        assert sim.close() == 0
    with launch(lost) as sim:
        assert same(in_game(sim, lost, MINES), board), "lost Mines: cursor moved"
        assert sim.close() == 0


# Where games added after the first seven stand in the chooser, and clues that
# lie where a frame round the cursor would be.
DOMINOSA, GALAXIES, SLANT = 7, 9, 19
MAGENTA = bytes((255, 0, 255))


def open_added(sim, home, index, name):
    """From the chooser of a first run, open a game added later."""
    wait_picture(sim)
    turn(sim, index)
    tap(sim)
    wait_until(f"{name} to open", lambda: current(home) == name)
    return wait_picture(sim)


def laid_out(home, name):
    """(left, top, tile) of a game without a status line, as it is shown."""
    log = (Path(home) / "app.log").read_text()
    sizes = re.findall(rf"puzzles: {name} (\d+)x(\d+) tile (\d+)", log)
    width, height, tile = (int(v) for v in sizes[-1])
    return (WIDTH - width) // 2, (HEIGHT - height) // 2, tile


def cursor_at(frame):
    """The middle of what is drawn in the cursor's colour."""
    found = [
        divmod(at // 4, WIDTH)
        for at in range(0, len(frame), 4)
        if frame[at : at + 3] == MAGENTA
    ]
    assert len(found) >= 80, f"the cursor is hard to see: {len(found)} pixels"
    ys, xs = zip(*found)
    return (min(xs) + max(xs)) // 2, (min(ys) + max(ys)) // 2


def every_place(sim, count):
    """The picture with the cursor on each of its places, and where it is."""
    frames = [sim.latest_frame()]
    for _ in range(count - 1):
        frames.append(turn(sim, 1))
    return [(frame, cursor_at(frame)) for frame in frames]


def disc(centre, radius):
    """The points of a circle. Asked for half a pixel short of the circle's
    own radius: further out its smoothed rim shows what is behind it."""
    x, y = centre
    reach = int(radius) + 1
    return [
        (x + i, y + j)
        for j in range(-reach, reach + 1)
        for i in range(-reach, reach + 1)
        if i * i + j * j <= radius * radius
    ]


def differing(frame, other, points):
    return [
        p for p in points
        if any(abs(a - b) > 3 for a, b in zip(pixel(frame, *p), pixel(other, *p)))
    ]


def farthest(places, point):
    return max(
        places,
        key=lambda p: (p[1][0] - point[0]) ** 2 + (p[1][1] - point[1]) ** 2,
    )[0]


def covered(places, clues, skip=lambda centre, cursor: False):
    """What is wrong where the cursor changes pixels of a clue. `clues` are
    (name, middle, pixels)."""
    wrong = []
    for name, centre, points in clues:
        clear = farthest(places, centre)
        for frame, cursor in places:
            lost = differing(frame, clear, points)
            if lost and not skip(centre, cursor):
                wrong.append(
                    f"{name}: {len(lost)} of {len(points)} pixels gone with "
                    f"the cursor at {cursor}"
                )
    return wrong


def slant_clues(home):
    """The clue circles of the saved game of Slant: (column, line, middle)."""
    text = value(Path(home) / "slant.sav", "DESC")
    w = int(re.match(r"\d+", value(Path(home) / "slant.sav", "PARAMS"))[0])
    left, top, tile = laid_out(home, "slant")
    at, found = 0, []
    for letter in text:
        if letter.isdigit():
            y, x = divmod(at, w + 1)
            found.append((x, y, (left + tile * (x + 1), top + tile * (y + 1))))
            at += 1
        else:
            at += ord(letter) - ord("a") + 1
    return found


def test_slant_clues_stay_visible_under_the_cursor(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        open_added(sim, home, SLANT, "slant")
        params = value(home / "slant.sav", "PARAMS")
        w, h = (int(v) for v in re.match(r"(\d+)x(\d+)", params).groups())
        left, top, tile = laid_out(home, "slant")
        places = every_place(sim, w * h)
        clues = [
            (f"clue at corner {x},{y}", middle, disc(middle, tile // 3 - 0.5))
            for x, y, middle in slant_clues(home)
        ]
        assert len(clues) > 20
        wrong = covered(places, clues)
        assert not wrong, f"{len(wrong)} times a clue is covered: {wrong[:5]}"

        # The frame is still seen on all four sides of its square.
        for k, (frame, _) in enumerate(places):
            x, y = k % w, k // w
            other = places[(k + w * h // 2) % (w * h)][0]
            x0, y0 = left + tile * (x + 1), top + tile * (y + 1)
            half, span = tile // 2, range(-10, 10)
            for side, line in {
                "left": [(x0 + d, y0 + half) for d in span],
                "right": [(x0 + tile - d, y0 + half) for d in span],
                "top": [(x0 + half, y0 + d) for d in span],
                "bottom": [(x0 + half, y0 + tile - d) for d in span],
            }.items():
                assert bands(frame, other, line), (
                    f"no frame to be seen at the {side} of square {x},{y}"
                )

        # And what Select did in the square under it.
        turn(sim, 1)  # round to the first square
        at = (0, 0)
        for x, y in ((0, 0), (w - 1, 0), (w // 2, h // 2), (0, h - 1),
                     (w - 1, h - 1)):
            turn(sim, (y - at[1]) * w + x - at[0])
            at = (x, y)
            frame = changed(sim, lambda: tap(sim), "a line")
            frame = sim.wait_stable(quiet=0.2, timeout=5)
            x0, y0 = left + tile * (x + 1), top + tile * (y + 1)
            for step in range(tile * 3 // 10, tile * 7 // 10 + 1):
                assert any(
                    luminance(pixel(frame, x0 + step + d, y0 + step)) < 0.1
                    for d in (-1, 0, 1)
                ), f"the line in square {x},{y} is not to be seen"
        assert sim.close() == 0


def dominosa_clues(places, home):
    """Each number, with 1 px about it."""
    left, top, tile = laid_out(home, "dominosa")
    n = int(re.match(r"\d+", value(home / "dominosa.sav", "PARAMS"))[0])
    found = []
    for y in range(n + 1):
        for x in range(n + 2):
            middle = (left + tile * 3 // 4 + tile * x + tile // 2,
                      top + tile * 3 // 4 + tile * y + tile // 2)
            clear = farthest(places, middle)
            reach = range(-tile // 4 - 1, tile // 4 + 2)
            back = pixel(clear, middle[0] + reach[0], middle[1] + reach[0])
            ink = [
                (i, j)
                for i in (middle[0] + d for d in reach)
                for j in (middle[1] + d for d in reach)
                if pixel(clear, i, j) != back
            ]
            assert ink, f"no number at {x},{y}"
            xs, ys = zip(*ink)
            found.append((
                f"number {x},{y}", middle,
                [(i, j) for i in range(min(xs) - 1, max(xs) + 2)
                 for j in range(min(ys) - 1, max(ys) + 2)],
            ))
    return found


def galaxies_dots(places, radius):
    found = []
    for frame, _ in places:
        for x, y, width in blobs(frame, b"\xff\xff\xff"):
            # The white inside of a whole dot, inside its black edge.
            if abs(width - (2 * radius - 1)) <= 2 and not any(
                    near((x, y), dot, 4) for dot in found):
                found.append((x, y))
    return found


@pytest.mark.parametrize("name", ["galaxies", "dominosa"])
def test_the_cursor_never_covers_a_clue(tmp_path, name):
    home = tmp_path / "home"
    with launch(home) as sim:
        open_added(sim, home, {"galaxies": GALAXIES, "dominosa": DOMINOSA}[name],
                   name)
        params = value(home / f"{name}.sav", "PARAMS")
        _, _, tile = laid_out(home, name)
        if name == "dominosa":
            n = int(re.match(r"\d+", params)[0])
            places = every_place(sim, (2 * n + 3) * (2 * n + 1))
            clues = dominosa_clues(places, home)
            wrong = covered(places, clues)
        else:
            w, h = (int(v) for v in re.match(r"(\d+)x(\d+)", params).groups())
            places = every_place(sim, (2 * w - 1) * (2 * h - 1))
            radius = tile // 4
            dots = galaxies_dots(places, radius)
            assert len(dots) >= 8, f"only {len(dots)} dots"
            clues = [(f"dot at {d}", d, disc(d, radius - 0.5)) for d in dots]
            # The game colours in the dot the cursor is on: that one is to be
            # whole, one colour inside its black edge.
            wrong = covered(places, clues,
                            lambda dot, cursor: near(dot, cursor, 4))
            on = 0
            for frame, cursor in places:
                for x, y in (d for d in dots if near(d, cursor, 4)):
                    on += 1
                    inside = {pixel(frame, *p) for p in disc((x, y), radius - 1)}
                    edge = [
                        min(luminance(pixel(frame, x + i * r, y + j * r))
                            for r in (radius - 1, radius, radius + 1))
                        for i, j in ((1, 0), (-1, 0), (0, 1), (0, -1))
                    ]
                    assert len(inside) == 1 and max(edge) < 0.2, (
                        f"the dot under the cursor at {cursor} is covered"
                    )
            assert on == len(dots), "not every dot has had the cursor"
        assert not wrong, f"{len(wrong)} times a clue is covered: {wrong[:5]}"
        assert sim.close() == 0
