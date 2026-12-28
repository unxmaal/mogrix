"""Reader has the look of our own apps: flat squares in black, bone and orange.

Build it first: uv run mogrix y2 build sdl_reader --target host
"""

from __future__ import annotations

import time

import pytest

from mogrix.y2.hostsim import BACK
from tests.y2.readerhelpers import (
    COLORS,
    FOOTER,
    GO_TO,
    HEIGHT,
    RESET,
    SIZE,
    WIDTH,
    after,
    changed,
    choose,
    close_settings,
    epub,
    hold,
    launch,
    page_of,
    press,
    same,
    save_picture,
    shown,
    step,
    wait_page,
    wait_picture,
)

BACKGROUND, PANEL, LINE = (14, 12, 9), (23, 20, 15), (74, 67, 54)
BONE, ORANGE = (236, 226, 201), (255, 106, 26)
#: The middle of the edge at the left of each control, and between two.
ROWS = [112 + 51 * n for n in range(5)]


@pytest.fixture
def book(tmp_path):
    return epub(tmp_path / "Book.epub", chapters=5, count=900)


def at(frame, x, y):
    start = (y * WIDTH + x) * 4
    return tuple(frame[start : start + 3])


def colors(frame, box):
    x0, y0, x1, y1 = box
    return {at(frame, x, y) for y in range(y0, y1) for x in range(x0, x1)}


def is_tile(frame, box, color):
    """A box of one color with corners that are not round, on the background."""
    x0, y0, x1, y1 = box
    corners = [(x0, y0), (x1 - 1, y0), (x0, y1 - 1), (x1 - 1, y1 - 1)]
    outside = [(x0 - 1, y0), (x0, y0 - 1), (x1, y1 - 1), (x1 - 1, y1)]
    return all(at(frame, *spot) == color for spot in corners) and all(
        at(frame, *spot) == BACKGROUND for spot in outside
    )


def test_the_settings_are_tiles(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        sim.wait_stable(quiet=0.5)
        frame = hold(sim)
        save_picture(sim, "settings", frame)
        assert is_tile(frame, (12, 12, 312, 82), BONE)
        assert is_tile(frame, (316, 12, 468, 82), ORANGE)
        # An edge of 12 px all round.
        for box in ((0, 0, WIDTH, 12), (0, 0, 12, HEIGHT), (468, 0, WIDTH, HEIGHT),
                    (0, 348, WIDTH, HEIGHT)):
            assert colors(frame, box) == {BACKGROUND}
        # The name and the number are black, and large.
        assert BACKGROUND in colors(frame, (24, 30, 300, 34))
        assert BACKGROUND in colors(frame, (320, 60, 400, 64))
        # The chosen control is of bone, wherever the wheel goes.
        for chosen in range(RESET + 1):
            found = [at(frame, 14, y) for y in ROWS]
            assert found == [BONE if n == chosen else PANEL for n in range(5)]
            frame = step(sim, 1)


def test_a_control_that_the_wheel_moves_is_orange(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        sim.wait_stable(quiet=0.5)
        hold(sim)
        for control in (SIZE, GO_TO):
            before = step(sim, 1 if control == SIZE else GO_TO - SIZE)
            assert at(before, 14, ROWS[control]) == BONE
            held = press(sim)
            assert at(held, 14, ROWS[control]) == ORANGE
            moved = step(sim, 110)
            # A row of squares, 10 px wide and one each 12 px, and all are full.
            y = ROWS[control]
            assert at(moved, 131, y) == at(moved, 131 + 12 * 22, y) == BACKGROUND
            assert at(moved, 140, y) == ORANGE
            if control == GO_TO:
                save_picture(sim, "go-to", moved)
            press(sim, BACK)


def test_the_page_is_bone_on_black(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        first = sim.wait_stable(quiet=0.5)
        save_picture(sim, "first-page", first)
        # The title of the chapter is black on orange, and small.
        orange = [y for y in range(HEIGHT - FOOTER) if at(first, 18, y) == ORANGE]
        assert 20 <= len(orange) <= 50
        after(sim, lambda: sim.wheel(1))
        page = page_of(sim.wait_stable(quiet=0.3))
        assert at(page, 0, 0) == BACKGROUND
        found = colors(page, (0, 0, WIDTH, HEIGHT - FOOTER))
        assert BONE in found and ORANGE not in found


def test_squares_show_how_far_one_is(tmp_path, book):
    """One thin row, and the page only for a moment after a turn."""
    y = HEIGHT - FOOTER + 9

    def squares(frame):
        return [at(frame, 13 + 12 * n, y) for n in range(38)]

    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        first = sim.wait_stable(quiet=0.5)
        assert squares(first) == [ORANGE] + [LINE] * 37
        assert at(first, 23, y) == BACKGROUND
        turned = changed(sim, lambda: sim.wheel(33))
        time.sleep(0.5)
        turned = sim.latest_frame()
        save_picture(sim, "page-number", turned)
        assert colors(turned, (440, 337, 468, 339)) >= {ORANGE}
        time.sleep(2)
        later = sim.latest_frame()
        save_picture(sim, "page", later)
        done = squares(later)
        assert set(done) == {ORANGE, LINE} and done == sorted(done, reverse=True)
        assert abs(done.count(ORANGE) - 38 * 33 / 64) <= 1
        # Only that line changed, and the text has all the rest.
        assert same(page_of(later), page_of(turned))


@pytest.mark.parametrize("damaged", [False, True])
def test_a_message_is_a_frame_with_an_orange_bar(tmp_path, damaged):
    book = None
    if damaged:
        book = tmp_path / "Damaged.epub"
        book.write_bytes(b"nothing of a book" * 9)
    with launch(tmp_path / "home", book) as sim:
        wait_picture(sim)
        frame = sim.wait_stable(quiet=0.5)
        save_picture(sim, "damaged-book" if damaged else "no-book", frame)
    assert at(frame, 5, 5) == at(frame, 35, 67) == BACKGROUND
    assert at(frame, 36, 68) == at(frame, 443, 119) == ORANGE
    assert at(frame, 36, 291) == at(frame, 443, 291) == at(frame, 37, 200) == BONE
    assert at(frame, 40, 280) == PANEL
    # The title is black, the text below is of bone.
    assert BACKGROUND in colors(frame, (50, 80, 300, 110))
    assert BONE in colors(frame, (45, 130, 440, 160))


def test_the_colors_are_ours_a_paper_and_a_dark_one(tmp_path, book):
    papers, words = [], set()
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        papers.append(at(sim.wait_stable(quiet=0.5), 0, 0))
        for n in range(3):
            choose(sim, COLORS, 1)
            close_settings(sim)
            frame = sim.wait_stable(quiet=0.5)
            papers.append(at(frame, 0, 0))
            words.add(shown(sim)[-1].words)
            if n < 2:
                assert ORANGE not in colors(page_of(frame), (0, 0, WIDTH, 60))
    assert papers[0] == papers[3] == BACKGROUND
    # The same text on each.
    assert len(words) == 1
    assert min(papers[1]) > 230 and 20 < max(papers[2]) < 50
