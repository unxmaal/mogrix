"""Reader: damaged books, a memory card that is pulled out, very large books,
and what it costs when nothing happens.

Build it first: uv run mogrix y2 build sdl_reader --target host
"""

from __future__ import annotations

import subprocess
import time
import zipfile

import pytest

from mogrix.y2.hostsim import BACK, SELECT
from tests.y2.readerhelpers import (
    GO_TO,
    SIZE,
    after,
    choose,
    cpu,
    epub,
    first_word,
    hold,
    inked,
    launch,
    mobi,
    pdf,
    peak_memory,
    press,
    same,
    save_picture,
    shown,
    step,
    wait_for,
    wait_page,
    wait_picture,
    wait_until,
    words,
)

#: A pread that fails as it does when the card is gone, once the file `pulled`
#: is in the home folder; that waits if `slow` is there.
_PULLED = r"""
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/types.h>
#include <unistd.h>
static int there(const char *name)
{
    char path[4096];
    snprintf(path, sizeof(path), "%s/%s", getenv("HOME"), name);
    return access(path, F_OK) == 0;
}
ssize_t pread64(int fd, void *to, size_t size, off64_t at)
{
    static ssize_t (*real)(int, void *, size_t, off64_t);
    if (!real)
        real = dlsym(RTLD_NEXT, "pread64");
    while (there("slow"))
        usleep(10000);
    if (there("pulled")) {
        errno = EIO;
        return -1;
    }
    return real(fd, to, size, at);
}
"""


@pytest.fixture(scope="session")
def card(tmp_path_factory):
    """The environment in which a test can pull the card out."""
    folder = tmp_path_factory.mktemp("card")
    source = folder / "card.c"
    source.write_text(_PULLED)
    library = folder / "card.so"
    subprocess.run(
        ["cc", "-shared", "-fPIC", "-o", library, source, "-ldl"], check=True
    )
    return {"LD_PRELOAD": str(library)}


@pytest.fixture(scope="session")
def large(tmp_path_factory):
    """400 chapters, a million words: twice as long as War and Peace."""
    path = tmp_path_factory.mktemp("large") / "Large.epub"
    return epub(path, chapters=400, count=2500)


def message(sim, name=None):
    """The picture of a message, which is centered and stays."""
    frame = wait_picture(sim)
    assert sim.returncode is None
    if name:
        save_picture(sim, name, frame)
    left, top, right, _ = inked(frame)
    assert abs((left + right) / 2 - 240) < 8 and top >= 60
    return frame


def leaves(sim):
    sim.tap(BACK)
    wait_until("end", lambda: sim.returncode is not None)
    assert sim.returncode == 0


BROKEN = {
    "empty.epub": b"",
    "empty.txt": b"",
    "noise.epub": bytes(range(256)) * 40,
    "noise.pdf": b"%PDF-1.7\n" + bytes(range(256)) * 40,
    "noise.mobi": bytes(range(256)) * 40,
    "noise.fb2": b"<?xml version='1.0'?><Fiction",
    "zip-without-a-book.epub": None,
}


@pytest.mark.parametrize("name", BROKEN)
def test_a_file_that_is_no_book_gets_a_message(tmp_path, name):
    book = tmp_path / name
    if BROKEN[name] is None:
        with zipfile.ZipFile(book, "w") as archive:
            archive.writestr("hello.txt", "hello")
    else:
        book.write_bytes(BROKEN[name])
    with launch(tmp_path / "home", book) as sim:
        message(sim, "damaged-book" if name == "noise.epub" else None)
        sim.wheel(3)
        sim.tap(SELECT)
        sim.key(SELECT, True)
        time.sleep(0.6)
        sim.key(SELECT, False)
        leaves(sim)


@pytest.mark.parametrize("part", [0.2, 0.6, 0.95])
def test_half_a_book_does_not_end_the_program(tmp_path, part):
    whole = epub(tmp_path / "whole.epub", chapters=8).read_bytes()
    book = tmp_path / "half.epub"
    book.write_bytes(whole[: int(len(whole) * part)])
    with launch(tmp_path / "home", book) as sim:
        wait_picture(sim)
        for _ in range(12):
            sim.wheel(5)
            time.sleep(0.03)
        assert sim.returncode is None
        leaves(sim)


def test_a_damaged_chapter_is_one_page_that_says_so(tmp_path):
    """And the book goes on after it."""
    book = epub(tmp_path / "Book.epub", chapters=3, count=300)
    data = bytearray(book.read_bytes())
    at = data.index(b"b/c1.xhtml") + len(b"b/c1.xhtml")
    data[at : at + 60] = b"\xff" * 60
    book.write_bytes(data)
    with launch(tmp_path / "home", book) as sim:
        page = wait_page(sim)
        while page.chapter == 0:
            page = after(sim, lambda: sim.wheel(1))
        assert page.chapter == 1
        while page.chapter == 1:
            page = after(sim, lambda: sim.wheel(1))
        assert page.words.startswith("Chapter 3 c2w0")
        assert sim.returncode is None


def test_the_card_is_pulled_out_while_reading(tmp_path, card):
    home = tmp_path / "home"
    book = epub(tmp_path / "Book.epub", chapters=60, count=3000)
    with launch(home, book, card) as sim:
        wait_page(sim)
        before = sim.latest_frame()
        (home / "pulled").touch()
        sim.wheel(100)
        wait_for(sim, "message", lambda frame: not same(frame, before))
        message(sim, "card-pulled")
        leaves(sim)


def test_the_card_is_pulled_out_before_it_opens(tmp_path, card):
    home = tmp_path / "home"
    home.mkdir()
    (home / "pulled").touch()
    for book in (epub(tmp_path / "a.epub"), pdf(tmp_path / "b.pdf")):
        with launch(home, book, card) as sim:
            message(sim)
            leaves(sim)


def test_a_file_that_becomes_shorter_while_open(tmp_path):
    book = epub(tmp_path / "Book.epub", chapters=60, count=3000)
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        with open(book, "r+b") as file:
            file.truncate(3000)
        before = sim.latest_frame()
        sim.wheel(100)
        wait_for(sim, "message", lambda frame: not same(frame, before))
        time.sleep(0.5)
        assert sim.returncode is None
        leaves(sim)


def test_the_place_is_kept_when_the_card_is_pulled_out(tmp_path, card):
    home = tmp_path / "home"
    book = epub(tmp_path / "Book.epub", chapters=60, count=3000)
    with launch(home, book, card) as sim:
        wait_page(sim)
        after(sim, lambda: sim.wheel(7))
        (home / "pulled").touch()
        for _ in range(40):
            sim.wheel(50)
            time.sleep(0.05)
        message(sim)
        left = shown(sim)[-1]
        leaves(sim)
    (home / "pulled").unlink()
    with launch(home, book, card) as sim:
        # That page, or one that the wheel had come to and the message took
        # the place of.
        assert first_word(wait_page(sim)) >= first_word(left) > (0, 0)


def test_a_card_that_does_not_answer_stops_nothing(tmp_path, card):
    """The window is there, says what it does, and closes when told to."""
    home = tmp_path / "home"
    home.mkdir()
    (home / "slow").touch()
    with launch(home, epub(tmp_path / "Slow Book.epub"), card) as sim:
        frame = wait_picture(sim)
        save_picture(sim, "opening", frame)
        sim.wheel(4)
        sim.tap(SELECT)
        start = time.monotonic()
        assert sim.close() == 0
        assert time.monotonic() - start < 1


def test_a_large_book_opens_at_once(tmp_path, large):
    with launch(tmp_path / "home", large) as sim:
        start = time.monotonic()
        page = wait_page(sim)
        opened = time.monotonic() - start
        print(f"first page after {opened:.2f} s")
        assert page.words.startswith("Chapter 1 ")
        assert opened < 2
        # Turning does not wait for the counting of its pages.
        page = after(sim, lambda: sim.wheel(1), timeout=1)
        assert page.pages == -1
        start = time.monotonic()
        assert sim.close() == 0
        assert time.monotonic() - start < 1


def test_the_place_in_a_large_book_is_found_at_once(tmp_path, large):
    """Also before its pages are counted."""
    home = tmp_path / "home"
    with launch(home, large) as sim:
        wait_page(sim)
        choose(sim, GO_TO, 60)
        page = wait_page(sim, lambda page: page.chapter > 100)
        time.sleep(0.3)
        left = after(sim, lambda: sim.wheel(1))
        sim.close()
    with launch(home, large) as sim:
        page = wait_page(sim, timeout=2)
        assert page.words == left.words and page.chapter == left.chapter


@pytest.mark.parametrize("kind", ["txt", "fb2"])
def test_a_book_that_takes_long_to_open_can_be_closed(tmp_path, kind):
    """6 MB of text; in an FB2, all of it is one chapter."""
    text = "\n\n".join(words(n, 5000) for n in range(150))
    book = tmp_path / f"Large.{kind}"
    if kind == "fb2":
        text = (
            "<FictionBook><body><section>"
            + "".join(f"<p>{line}</p>" for line in text.split("\n\n"))
            + "</section></body></FictionBook>"
        )
    book.write_text(text)
    with launch(tmp_path / "home", book) as sim:
        time.sleep(0.2)
        start = time.monotonic()
        assert sim.close() == 0
        assert time.monotonic() - start < 1
    with launch(tmp_path / "home2", book) as sim:
        start = time.monotonic()
        wait_page(sim, timeout=20)
        print(f"{kind}: first page after {time.monotonic() - start:.2f} s, "
              f"{peak_memory(sim)} MB")


def test_a_large_book_does_not_fill_the_memory(tmp_path, large):
    with launch(tmp_path / "home", large) as sim:
        wait_page(sim)
        used = 0.0
        while cpu(sim) > used:  # until all pages are counted
            used = cpu(sim)
            time.sleep(0.5)
        page = after(sim, lambda: sim.wheel(1))
        assert page.pages > 5000
        print(f"{page.pages} pages, {used:.1f} s to count, {peak_memory(sim)} MB")
        assert peak_memory(sim) < 120


def test_it_rests_when_nothing_happens(tmp_path):
    """On a page and in the settings: no pictures and no processor time."""
    with launch(tmp_path / "home", epub(tmp_path / "Book.epub")) as sim:
        wait_page(sim)
        sim.wait_stable(quiet=0.5)
        time.sleep(2)  # its place is saved
        for _ in range(2):
            frames, used = sim.frames, cpu(sim)
            time.sleep(3)
            assert sim.frames == frames
            assert cpu(sim) - used <= 0.01
            hold(sim)
            step(sim, SIZE)


def test_it_rests_while_it_is_hidden(tmp_path, large):
    """Also in the middle of counting pages, which it goes on with later."""
    with launch(tmp_path / "home", large) as sim:
        wait_page(sim)
        sim.visible(False)
        time.sleep(0.5)
        frames, used = sim.frames, cpu(sim)
        time.sleep(2)
        assert sim.frames == frames
        assert cpu(sim) - used <= 0.01
        sim.visible(True)
        wait_until("picture", lambda: sim.frames > frames)
        # How long that takes depends on what else the computer does.
        wait_until("counting", lambda: cpu(sim) - used > 0.1)
        assert after(sim, lambda: sim.wheel(1)).page == 1


def test_the_place_is_saved_when_it_is_hidden(tmp_path):
    home, book = tmp_path / "home", epub(tmp_path / "Book.epub")
    with launch(home, book) as sim:
        wait_page(sim)
        left = after(sim, lambda: sim.wheel(3))
        sim.visible(False)
        time.sleep(0.3)
        sim._kill()
        wait_until("end", lambda: sim.returncode is not None)
    with launch(home, book) as sim:
        assert wait_page(sim).words == left.words


def test_a_book_with_a_copy_protection_is_refused(tmp_path):
    book = mobi(tmp_path / "Bought.azw", "<html><body>x</body></html>", encryption=2)
    with launch(tmp_path / "home", book) as sim:
        message(sim, "copy-protected")
        assert not shown(sim)
        leaves(sim)


def test_settings_are_not_lost_with_a_book_that_fails(tmp_path, card):
    """The card goes while the settings are open: they give way to the
    message."""
    home = tmp_path / "home"
    with launch(home, epub(tmp_path / "Book.epub"), card) as sim:
        wait_page(sim)
        sim.wait_stable(quiet=0.5)
        hold(sim)
        step(sim, SIZE)
        press(sim)
        step(sim, 3)
        (home / "pulled").touch()
        press(sim)
        # A size needs no reading; the font's file and the book's text do.
        time.sleep(0.3)
        assert sim.returncode is None
        assert sim.close() == 0
    assert '"fontSize": 23' in (home / "config.json").read_text()
