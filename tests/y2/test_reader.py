"""Reader: opening a book, turning its pages, and leaving.

Build it first: uv run mogrix y2 build sdl_reader --target host
"""

from __future__ import annotations

import time

import pytest

from mogrix.y2 import recipe
from mogrix.y2.hostsim import BACK, SELECT
from tests.y2.readerhelpers import (
    FOOTER,
    HEIGHT,
    WIDTH,
    after,
    changed,
    epub,
    first_word,
    inked,
    launch,
    save_picture,
    shown,
    wait_page,
    wait_picture,
    wait_until,
    words,
)


@pytest.fixture
def book(tmp_path):
    return epub(tmp_path / "Three Chapters.epub")


def test_the_recipe_is_an_app():
    app = recipe.load("sdl_reader").app
    assert (app.id, app.name) == ("reader", "Reader")


def test_the_first_page_is_shown(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        page = wait_page(sim)
        frame = sim.wait_stable(quiet=0.3)
        save_picture(sim, "first-page", frame)
        sim.wheel(1)
        wait_page(sim, lambda page: page.page == 1)
        # Of the second page, as the first begins with a heading.
        left, top, right, bottom = inked(sim.wait_stable(quiet=0.3))
    assert page.words.startswith("Chapter 1 c0w0 c0w1 ")
    assert 12 <= left <= 20 and WIDTH - 20 <= right <= WIDTH - 12
    assert top <= 16 and bottom <= HEIGHT - FOOTER


def test_the_page_number_has_a_line_of_its_own(tmp_path, book):
    """Below the page, and it changes with the page."""
    strip = (0, HEIGHT - FOOTER, WIDTH, HEIGHT)
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        sim.wheel(1)
        wait_page(sim, lambda page: page.page == 1)
        first = sim.wait_stable(quiet=0.3)
        sim.wheel(1)
        wait_page(sim, lambda page: page.page == 2)
        second = sim.wait_stable(quiet=0.3)
    assert inked(first, strip) and inked(second, strip)
    start = (HEIGHT - FOOTER) * WIDTH * 4
    assert first[start:] != second[start:]
    # No text comes near it.
    assert inked(first)[3] <= HEIGHT - FOOTER


def test_a_click_turns_one_page(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        first = wait_page(sim)
        second = after(sim, lambda: sim.wheel(1))
        third = after(sim, lambda: sim.wheel(1))
        assert (second.page, third.page) == (1, 2)
        assert first_word(first) < first_word(second) < first_word(third)
        assert after(sim, lambda: sim.wheel(-1))[:2] == second[:2]
        assert after(sim, lambda: sim.wheel(-1))[:2] == first[:2]


def test_a_short_press_of_select_turns_a_page(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        assert after(sim, lambda: sim.tap(SELECT)).page == 1
        time.sleep(0.7)
        assert len(shown(sim)) == 2


def test_no_word_is_lost_between_pages(tmp_path):
    """Each page goes on where the one before ended, and a new chapter is on a
    new page."""
    book = epub(tmp_path / "Book.epub", chapters=2, count=250)
    with launch(tmp_path / "home", book) as sim:
        page = wait_page(sim)
        seen = []
        while page.chapter == 0:
            seen.append(page.words)
            page = after(sim, lambda: sim.wheel(1))
        assert page.words.startswith("Chapter 2 c1w0 ")
    assert " ".join(seen) == "Chapter 1 " + words(0, 250)


def test_quick_turning_skips_to_the_last_page(tmp_path):
    book = epub(tmp_path / "Book.epub", chapters=6, count=1500)
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        for _ in range(60):
            sim.wheel(1)
        sim.wait_stable(quiet=0.5)
        drawn = len(shown(sim))
        assert drawn <= 30
        page = after(sim, lambda: sim.wheel(1))
        assert round(page.part * (page.pages - 1)) == 61
        for _ in range(4):
            sim.wheel(-20)
        wait_page(sim, lambda page: page.part == 0)
        assert len(shown(sim)) <= drawn + 5


def test_it_stops_at_both_ends(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        first = wait_page(sim)
        assert after(sim, lambda: sim.wheel(-3))[:2] == first[:2]
        last = after(sim, lambda: sim.wheel(90))
        assert last.chapter == 2 and last.part == 1
        assert after(sim, lambda: sim.wheel(5))[:2] == last[:2]
        assert after(sim, lambda: sim.wheel(-1)).part < 1


def test_without_a_book_it_says_so(tmp_path):
    with launch(tmp_path / "home") as sim:
        frame = wait_picture(sim)
        save_picture(sim, "no-book", frame)
        left, top, right, bottom = inked(frame)
        assert right - left > 200 and bottom - top > 80
        # Nothing here turns or opens, and nothing breaks.
        sim.wheel(3)
        sim.tap(SELECT)
        sim.key(SELECT, True)
        time.sleep(0.7)
        sim.key(SELECT, False)
        sim.tap(BACK)
        wait_until("end", lambda: sim.returncode is not None)
        assert sim.returncode == 0


def test_back_leaves(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        sim.tap(BACK)
        wait_until("end", lambda: sim.returncode is not None)
        assert sim.returncode == 0


def test_it_closes_when_told_to(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        start = time.monotonic()
        assert sim.close() == 0
        assert time.monotonic() - start < 1


def test_bold_and_italic_text_look_different(tmp_path):
    """In the reader's own font, which was one file for all of them."""
    text = "The quick brown fox jumps over the lazy dog"
    book = epub(
        tmp_path / "Book.epub",
        body=[f"<p>{text}</p>", f"<p><b>{text}</b></p>", f"<p><i>{text}</i></p>"],
    )
    pictures = []
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        pictures.append(sim.wait_stable(quiet=0.3))
        for _ in range(2):
            changed(sim, lambda: sim.wheel(1))
            pictures.append(sim.wait_stable(quiet=0.3))

    def ink(frame):
        page = frame[: (HEIGHT - FOOTER) * WIDTH * 4]
        return sum(abs(value - page[0]) for value in page[::4])

    plain, bold, italic = pictures
    assert ink(bold) > ink(plain) * 1.15
    size = (HEIGHT - FOOTER) * WIDTH * 4
    assert italic[:size] != plain[:size] and ink(italic) < ink(bold)
