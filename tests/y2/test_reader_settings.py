"""Reader: the place in a book, and the settings, with the wheel, Select and
Back only.

Build it first: uv run mogrix y2 build sdl_reader --target host
"""

from __future__ import annotations

import shutil
import subprocess
import time

import pytest

from mogrix.y2.hostsim import BACK
from tests.y2.readerhelpers import (
    COLORS,
    FONT,
    GO_TO,
    RESET,
    SIZE,
    after,
    choose,
    close_settings,
    epub,
    first_word,
    hold,
    inked,
    launch,
    luminance,
    page_of,
    press,
    same,
    save_picture,
    shown,
    step,
    wait_page,
    wait_until,
)


@pytest.fixture
def book(tmp_path):
    return epub(tmp_path / "Book.epub", chapters=5, count=900)


def turn_to(sim, clicks):
    """A page some way into the book, once all pages are counted."""
    wait_page(sim)
    sim.wait_stable(quiet=0.5)
    sim.wheel(clicks)
    wait_page(sim, lambda page: page.part > 0)
    sim.wait_stable(quiet=0.5)
    return shown(sim)[-1]


@pytest.fixture(scope="session")
def slow_card(tmp_path_factory):
    """The environment in which each file takes 0.8 s to reach the card."""
    folder = tmp_path_factory.mktemp("slow")
    source = folder / "slow.c"
    source.write_text(
        "#include <unistd.h>\n"
        "int fsync(int fd) { (void)fd; usleep(800000); return 0; }\n"
    )
    library = folder / "slow.so"
    subprocess.run(["cc", "-shared", "-fPIC", "-o", library, source], check=True)
    return {"LD_PRELOAD": str(library)}


def number(word):
    """Words in reading order, for `book`."""
    return word[0] * 900 + word[1]


def test_it_opens_at_the_last_place(tmp_path, book):
    home = tmp_path / "home"
    with launch(home, book) as sim:
        left = turn_to(sim, 17)
        assert sim.close() == 0
    with launch(home, book) as sim:
        page = wait_page(sim)
        assert page[:2] == left[:2] and page.words == left.words
        # The pages were counted before and are not counted again.
        assert page.pages > 0


def test_back_keeps_the_place_too(tmp_path, book):
    home = tmp_path / "home"
    with launch(home, book) as sim:
        left = turn_to(sim, 9)
        sim.tap(BACK)
        wait_until("end", lambda: sim.returncode is not None)
    with launch(home, book) as sim:
        assert wait_page(sim).words == left.words


def test_the_place_is_kept_when_the_power_fails(tmp_path, book):
    home = tmp_path / "home"
    with launch(home, book) as sim:
        left = turn_to(sim, 12)
        time.sleep(2.2)
        sim._kill()
        wait_until("end", lambda: sim.returncode is not None)
    with launch(home, book) as sim:
        assert wait_page(sim).words == left.words


def test_saving_to_a_slow_card_holds_nothing_up(tmp_path, book, slow_card):
    home = tmp_path / "home"
    with launch(home, book, env=slow_card) as sim:
        wait_page(sim)
        sim.wait_stable(quiet=0.5)
        # The place is saved 1.5 s after the last turn.
        for wait in (1.35, 1.6, 1.9):
            after(sim, lambda: sim.wheel(1))
            time.sleep(wait)
            start = time.monotonic()
            after(sim, lambda: sim.wheel(1))
            assert time.monotonic() - start < 0.4
        time.sleep(1.2)
        count = len(shown(sim))
        hold(sim)
        press(sim, BACK)
        assert sim.returncode is None and len(shown(sim)) == count
        left = after(sim, lambda: sim.wheel(1))
        time.sleep(1.6)
        assert sim.close() == 0
    with launch(home, book) as sim:
        assert wait_page(sim).words == left.words


def test_each_book_has_its_own_place(tmp_path, book):
    """Known by name and size: a new edition starts at its beginning, and the
    same file in another folder where it was left."""
    home = tmp_path / "home"
    with launch(home, book) as sim:
        left = turn_to(sim, 12)
        sim.close()
    (tmp_path / "other").mkdir()
    moved = shutil.copy(book, tmp_path / "other" / book.name)
    with launch(home, moved) as sim:
        assert wait_page(sim).words == left.words
        sim.close()
    longer = epub(tmp_path / "other" / book.name, chapters=6, count=900)
    with launch(home, longer) as sim:
        assert wait_page(sim).part == 0


def test_a_damaged_place_is_no_place(tmp_path, book):
    home = tmp_path / "home"
    with launch(home, book) as sim:
        turn_to(sim, 12)
        sim.close()
    (saved,) = (home / "places").iterdir()
    whole = saved.read_text()
    for text in ("", whole[:20], whole.replace("\n", "\n-", 2), "\0" * 300):
        saved.write_text(text)
        with launch(home, book) as sim:
            assert wait_page(sim).part == 0
            sim.close()


def test_holding_select_opens_the_settings_and_back_closes_them(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        page = sim.wait_stable(quiet=0.5)
        frame = hold(sim)
        save_picture(sim, "settings", frame)
        # Nothing in it moves the page behind.
        step(sim, 2)
        assert same(press(sim, BACK), page)
        assert len(shown(sim)) == 1
        assert sim.returncode is None


def test_the_wheel_moves_between_all_controls(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        sim.wait_stable(quiet=0.5)
        first = hold(sim)
        seen = [first]
        for _ in range(RESET):
            seen.append(step(sim, 1))
        assert len(set(seen)) == RESET + 1
        # From the last to the first, and quick clicks are not lost.
        assert same(step(sim, 1), first)
        assert same(step(sim, 3), seen[3])
        assert same(step(sim, -3), first)


def test_a_size_changes_the_text_and_keeps_the_place(tmp_path, book):
    home = tmp_path / "home"
    with launch(home, book) as sim:
        old = turn_to(sim, 40)
        choose(sim, SIZE, 8)
        large = wait_page(sim, lambda page: page.words != old.words)
        # The word that the page began with is still on it.
        assert old.words.split()[0] in large.words.split()
        assert len(large.words) < len(old.words) * 0.7
        close_settings(sim)
        save_picture(sim, "large-text", sim.wait_stable(quiet=0.3))
        choose(sim, SIZE, -8)
        again = wait_page(sim, lambda page: page.words != large.words)
        assert again.words == old.words
        close_settings(sim)
        choose(sim, SIZE, 5)
        chosen = wait_page(sim, lambda page: page.words != old.words)
        sim.close()
    with launch(home, book) as sim:
        assert wait_page(sim).words == chosen.words


def test_a_size_has_limits(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        choose(sim, SIZE, 90)
        page = wait_page(sim, lambda page: len(shown(sim)) > 1)
        assert len(page.words.split()) >= 10
        close_settings(sim)
        save_picture(sim, "largest-text", sim.wait_stable(quiet=0.3))
        count = len(shown(sim))
        choose(sim, SIZE, -90)
        page = wait_page(sim, lambda page: len(shown(sim)) > count)
        assert len(page.words.split()) >= 120
        close_settings(sim)
        save_picture(sim, "smallest-text", sim.wait_stable(quiet=0.3))


def test_back_lets_go_of_a_size_without_changing_it(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        sim.wait_stable(quiet=0.5)
        hold(sim)
        before = step(sim, SIZE)
        press(sim)
        assert not same(step(sim, 5), before)
        assert same(press(sim, BACK), before)
        assert len(shown(sim)) == 1


def test_fonts_change_the_text_and_keep_the_place(tmp_path, book):
    home = tmp_path / "home"
    looks = []
    with launch(home, book) as sim:
        old = turn_to(sim, 30)
        looks.append(sim.latest_frame())
        for n in range(4):
            count = len(shown(sim))
            choose(sim, FONT, 1)
            wait_until("page in it", lambda n=count: len(shown(sim)) > n)
            page = shown(sim)[-1]
            assert old.words.split()[0] in page.words.split()
            close_settings(sim)
            looks.append(sim.wait_stable(quiet=0.3))
            save_picture(sim, f"font-{n}", looks[-1])
        sim.close()
    assert len({look[:480 * 4 * 330] for look in looks}) == 5
    with launch(home, book) as sim:
        assert wait_page(sim).words == page.words
        assert same(page_of(sim.wait_stable(quiet=0.3)), page_of(looks[-1]))


def test_every_color_theme_is_readable(tmp_path, book):
    home = tmp_path / "home"
    papers = []
    with launch(home, book) as sim:
        old = turn_to(sim, 11)
        for n in range(3):
            count = len(shown(sim))
            choose(sim, COLORS, 1)
            wait_until("page in it", lambda n=count: len(shown(sim)) > n)
            assert shown(sim)[-1].words == old.words
            close_settings(sim)
            frame = sim.wait_stable(quiet=0.3)
            save_picture(sim, f"theme-{n + 1}", frame)
            page = frame[: 480 * 4 * 338]
            paper = luminance(frame)
            most = max(
                abs(luminance(page[at : at + 3]) - paper)
                for at in range(0, len(page), 4)
            )
            assert most > 120, f"theme {n + 1}"
            papers.append(frame[:3])
        sim.close()
    assert len(set(papers)) == 3
    with launch(home, book) as sim:
        wait_page(sim)
        assert sim.wait_stable(quiet=0.3)[:3] == papers[-1]


def test_going_to_a_part_of_the_book(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        page = turn_to(sim, 1)
        choose(sim, GO_TO, 49)
        half = wait_page(sim, lambda page: page.part > 0.3)
        # It goes there at once, and the settings are closed.
        assert abs(half.part - 0.5) < 0.02
        assert after(sim, lambda: sim.wheel(1)).part > half.part
        choose(sim, GO_TO, 90)
        last = wait_page(sim, lambda page: page.part > 0.8)
        assert last.part == 1
        choose(sim, GO_TO, -100)
        assert wait_page(sim, lambda page: page.part < 0.1).part == 0
    assert page.pages == last.pages


def test_going_is_shown_before_it_is_done(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        turn_to(sim, 1)
        hold(sim)
        still = step(sim, GO_TO)
        press(sim)
        moved = step(sim, 40)
        save_picture(sim, "go-to", moved)
        assert not same(moved, still)
        count = len(shown(sim))
        assert same(press(sim, BACK), still)
        assert len(shown(sim)) == count


def test_a_reset_gives_the_first_look_again(tmp_path, book):
    with launch(tmp_path / "home", book) as sim:
        old = turn_to(sim, 10)
        look = sim.latest_frame()
        choose(sim, SIZE, 6)
        wait_page(sim, lambda page: page.words != old.words)
        close_settings(sim)
        choose(sim, COLORS, 2)
        close_settings(sim)
        hold(sim)
        step(sim, RESET)
        press(sim)
        wait_page(sim, lambda page: page.words == old.words)
        close_settings(sim)
        assert same(page_of(sim.wait_stable(quiet=0.3)), page_of(look))


def test_it_closes_in_time_with_the_settings_open(tmp_path, book):
    """They were all that closed, and the player had to kill the program."""
    home = tmp_path / "home"
    for taps in range(2):
        with launch(home, book) as sim:
            wait_page(sim)
            choose(sim, SIZE, 3)
            for _ in range(taps):
                press(sim)  # a slider is held
            start = time.monotonic()
            assert sim.close() == 0
            assert time.monotonic() - start < 1


def test_damaged_settings_are_the_first_ones(tmp_path, book):
    home = tmp_path / "home"
    with launch(home, book) as sim:
        first = wait_page(sim)
        look = sim.wait_stable(quiet=0.5)
        choose(sim, FONT, 1)
        wait_page(sim, lambda page: len(shown(sim)) > 1)
        sim.close()
    settings = home / "config.json"
    assert '"fontName": "Roboto"' in settings.read_text()
    wild = '{\n  "fontName": "Gone",\n  "fontSize": 9999,\n  "readingStyle": -7\n}'
    for text in ("", '{"fontSi', "\0" * 100, wild):
        settings.write_text(text)
        with launch(home, book) as sim:
            page = wait_page(sim)
            assert first_word(page) == (0, 0)
            if text is not wild:
                assert page.words == first.words
                assert same(sim.wait_stable(quiet=0.5), look)
            assert inked(sim.wait_stable(quiet=0.3))
            sim.close()


def test_the_page_number_is_right_in_the_middle(tmp_path, book):
    """The part shown is the page over all pages."""
    with launch(tmp_path / "home", book) as sim:
        page = turn_to(sim, 33)
        assert number(first_word(page)) > 0
        at = round(page.part * (page.pages - 1))
        assert at == 33
