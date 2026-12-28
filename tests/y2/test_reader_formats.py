"""Reader: the kinds of books, and the scripts it has letters for.

Build it first: uv run mogrix y2 build sdl_reader --target host
"""

from __future__ import annotations

import struct
import zlib

import pytest

from mogrix.y2 import recipe
from tests.y2.readerhelpers import (
    COLORS,
    FOOTER,
    HEIGHT,
    SIZE,
    WIDTH,
    after,
    choose,
    close_settings,
    epub,
    inked,
    launch,
    mobi,
    page_of,
    pdf,
    same,
    save_picture,
    shown,
    wait_page,
    wait_picture,
    words,
)

PAGE = (HEIGHT - FOOTER) * WIDTH * 4


def wrapped(text, width=72):
    """As old text files are: each line ends before it is `width` long."""
    lines, line = [], ""
    for word in text.split():
        if line and len(line) + 1 + len(word) > width:
            lines.append(line)
            line = word
        else:
            line = f"{line} {word}".strip()
    return "\n".join([*lines, line])


def first_page(tmp_path, book, name=None):
    with launch(tmp_path / "home", book) as sim:
        page = wait_page(sim)
        frame = sim.wait_stable(quiet=0.3)
        if name:
            save_picture(sim, name, frame)
        assert sim.returncode is None
        return page, frame


def test_plain_text_with_short_lines_fills_the_screen(tmp_path):
    """Its own line ends are not kept, as they come at half the screen."""
    book = tmp_path / "Old Text.txt"
    book.write_text(f"{wrapped(words(0, 90))}\n\n{wrapped(words(1, 300))}\n")
    page, frame = first_page(tmp_path, book, "text-file")
    assert page.words.startswith(words(0, 60))
    # Every line but a paragraph's last one reaches near the right edge.
    for top in range(60, 100, 25):
        assert inked(frame, (0, top, WIDTH, top + 25))[2] > WIDTH - 90


def test_plain_text_keeps_lines_that_are_meant(tmp_path):
    book = tmp_path / "Poem.txt"
    book.write_text("Short line one\nShort line two\nAnd three\n" * 3)
    _, frame = first_page(tmp_path, book)
    _, top, right, bottom = inked(frame)
    assert bottom - top > 8 * 25 - 10 and right < WIDTH / 2


def test_a_long_text_is_in_parts_and_loses_nothing(tmp_path):
    """Parts are laid out one at a time. A heading starts one."""
    book = tmp_path / "Long.txt"
    book.write_text("\n\n\n".join(
        f"CHAPTER {n}\n\n{wrapped(words(n, 6000))}" for n in range(5)
    ))
    with launch(tmp_path / "home", book) as sim:
        page = wait_page(sim)
        assert page.words.startswith("CHAPTER 0 c0w0 c0w1")
        seen = []
        for _ in range(1000):
            seen += page.words.split()
            if page.part == 1:
                break
            page = after(sim, lambda: sim.wheel(1))
    expected = " ".join(f"CHAPTER {n} {words(n, 6000)}" for n in range(5))
    assert seen == expected.split()


@pytest.mark.parametrize("encoding", ["utf-8", "utf-8-sig", "utf-16", "cp1252"])
def test_the_encodings_of_western_text(tmp_path, encoding):
    text = "Grüße, “señor” – déjà vu: 5 €"
    book = tmp_path / "Text.txt"
    book.write_bytes(text.encode(encoding))
    assert first_page(tmp_path, book)[0].words == text


def test_russian_text_in_the_old_encoding(tmp_path):
    text = "Все счастливые семьи похожи друг на друга, ёлка"
    book = tmp_path / "Text.txt"
    book.write_bytes(text.encode("cp1251"))
    assert first_page(tmp_path, book)[0].words == text


def test_markup_in_plain_text_is_text(tmp_path):
    book = tmp_path / "Text.txt"
    book.write_text("if a < b && c > d then <b>bold</b> &amp; so on")
    assert first_page(tmp_path, book)[0].words == book.read_text()


def test_fb2(tmp_path):
    book = tmp_path / "Book.fb2"
    book.write_text(
        '<?xml version="1.0" encoding="utf-8"?><FictionBook '
        'xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description>'
        "<title-info><book-title>T</book-title></title-info></description><body>"
        f"<section><title><p>Глава</p></title><p>{words(0, 500)}</p></section>"
        "</body></FictionBook>"
    )
    with launch(tmp_path / "home", book) as sim:
        first = wait_page(sim)
        assert "Глава c0w0 c0w1" in first.words
        second = after(sim, lambda: sim.wheel(1))
        assert second.pages > 2 and "c0w0 " not in second.words
        old = second.words.split()[0]
        choose(sim, SIZE, 6)
        page = wait_page(sim, lambda page: page.words != second.words)
        assert old in page.words.split()


def test_mobi(tmp_path):
    text = "".join(f"<p>{words(n, 60)}</p>" for n in range(12))
    book = mobi(tmp_path / "Book.mobi", f"<html><body><h1>Kindle</h1>{text}</body></html>")
    with launch(tmp_path / "home", book) as sim:
        assert wait_page(sim).words.startswith("Kindle c0w0 c0w1")
        page = after(sim, lambda: sim.wheel(2))
        assert page.pages > 3 and page.page == 2


def test_a_pdf_fills_the_width_and_scrolls_before_it_turns(tmp_path):
    book = pdf(tmp_path / "Paper.pdf")
    with launch(tmp_path / "home", book) as sim:
        first = wait_page(sim)
        frame = sim.wait_stable(quiet=0.3)
        save_picture(sim, "pdf", frame)
        left, _, _right, _ = inked(frame)
        assert left < 30
        pages = [first.page]
        while pages[-1] < 2:
            before = sim.latest_frame()
            pages.append(after(sim, lambda: sim.wheel(1)).page)
            assert not same(sim.wait_stable(quiet=0.1), before)
        # Some clicks on each page, and none is passed by.
        assert pages == sorted(pages)
        assert 2 <= pages.count(0) <= 6 and pages.count(1) == pages.count(0)
        # Back up it goes to the end of the page before.
        count = pages.count(1)
        back = [after(sim, lambda: sim.wheel(-1)).page for _ in range(2 * count)]
        assert back == [1] * count + [0] * count
        assert same(page_of(sim.wait_stable(quiet=0.3)), page_of(frame))


def test_a_pdf_opens_at_the_last_place(tmp_path):
    home, book = tmp_path / "home", pdf(tmp_path / "Paper.pdf")
    with launch(home, book) as sim:
        wait_page(sim)
        after(sim, lambda: sim.wheel(6))
        frame = sim.wait_stable(quiet=0.3)
        assert shown(sim)[-1].page > 0
        sim.close()
    with launch(home, book) as sim:
        wait_page(sim)
        assert same(page_of(sim.wait_stable(quiet=0.3)), page_of(frame))


def test_a_pdf_takes_the_colors_too(tmp_path):
    with launch(tmp_path / "home", pdf(tmp_path / "Paper.pdf")) as sim:
        wait_page(sim)
        choose(sim, COLORS, 2)
        close_settings(sim)
        frame = sim.wait_stable(quiet=0.3)
        save_picture(sim, "pdf-dark", frame)
        assert max(frame[:3]) < 60 and inked(frame)


def test_a_small_pdf_page_is_shown_whole(tmp_path):
    book = pdf(tmp_path / "Slide.pdf", pages=2, lines=5, size=(400, 200), margin=30)
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        assert after(sim, lambda: sim.wheel(1)).page == 1


@pytest.mark.parametrize("name", ["BOOK.EPUB", "wrong ending.txt.epub", "a.b.epub"])
def test_the_ending_may_be_in_capitals(tmp_path, name):
    assert first_page(tmp_path, epub(tmp_path / name))[0].words.startswith("Chapter 1")


def test_a_picture_in_a_book_fits_the_screen(tmp_path):
    """Larger than the screen, as covers are."""
    row = b"\0" + bytes((200, 30, 30)) * 1200

    def chunk(kind, body):
        return (struct.pack(">I", len(body)) + kind + body
                + struct.pack(">I", zlib.crc32(kind + body)))

    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", 1200, 1600, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(row * 1600)) + chunk(b"IEND", b"")
    )
    book = epub(
        tmp_path / "Cover.epub", body=['<p><img src="c.png"/></p>', "<p>Text</p>"],
        extra={"b/c.png": png},
    )
    with launch(tmp_path / "home", book) as sim:
        wait_page(sim)
        left, top, right, bottom = inked(sim.wait_stable(quiet=0.3))
        assert abs((right - left) / (bottom - top) - 0.75) < 0.03
        assert bottom - top > 280
        assert after(sim, lambda: sim.wheel(1)).words == "Text"


SCRIPTS = {
    "Greek": "Η γρήγορη αλεπού",
    "Cyrillic": "Съешь ещё этих булок",
    "Hebrew": "דג סקרן שט בים",
    "Arabic": "نص حكيم له سر قاطع",
    "Devanagari": "ऋषियों को सताने वाले",
    "Bengali": "আমি কাঁচ খেতে পারি",
    "Tamil": "யாமறிந்த மொழிகளிலே",
    "Thai": "เป็นมนุษย์สุดประเสริฐ",
    "Georgian": "ვეპხის ტყაოსანი",
    "Armenian": "Կրնամ ապակի ուտել",
    "Ethiopic": "ሰማይ አይታረስ ንጉሥ",
    "Vietnamese": "Tôi có thể ăn thủy tinh",
}


def test_scripts_that_have_letters(tmp_path):
    """Each is drawn as letters: not as nothing, and not as a row of boxes,
    which is what a script without a font gives."""
    texts = list(SCRIPTS.values())
    body = [f"<p>{text}</p>" for text in texts] + ["<p>𐎀𐎁𐎂𐎃𐎄𐎅</p>"]
    pictures = []
    with launch(tmp_path / "home", epub(tmp_path / "Book.epub", body=body)) as sim:
        for n in range(len(body)):
            if n:
                after(sim, lambda: sim.wheel(1))
            else:
                wait_page(sim)
            pictures.append(sim.wait_stable(quiet=0.2)[:PAGE])
    assert len(set(pictures)) == len(body)
    assert all(inked(picture) for picture in pictures)
    book = epub(tmp_path / "All.epub", body=[
        '<p style="line-height:1.1">'
        + "<br/>".join(f"{name}: {text}" for name, text in SCRIPTS.items()) + "</p>"
    ])
    first_page(tmp_path, book, "scripts")


def test_a_title_that_is_too_long_is_cut(tmp_path):
    """Only a message shows the title, in the bar at its top."""
    book = tmp_path / ("A Very Long Title " * 8 + ".epub")
    book.write_bytes(b"nothing of a book" * 9)
    with launch(tmp_path / "home", book) as sim:
        wait_picture(sim)
        frame = sim.wait_stable(quiet=0.5)
        save_picture(sim, "long-title", frame)
    bar = [frame[(y * WIDTH + 38) * 4 :][: 404 * 4] for y in range(72, 116)]
    columns = [x for row in bar for x in range(404) if row[x * 4] < 60]
    assert 10 <= min(columns) < 20 and 340 < max(columns) < 392


def test_a_file_without_a_known_ending(tmp_path):
    book = tmp_path / "README"
    book.write_bytes(epub(tmp_path / "x.epub").read_bytes())
    with launch(tmp_path / "home", book) as sim:
        assert wait_page(sim).words.startswith("Chapter 1")


def test_every_type_that_the_player_lists_opens(tmp_path):
    """The player shows the files with these endings, and only those."""
    words = "<p>one two three</p>"
    page = f"<html><body>{words}</body></html>"
    fb2 = (
        '<?xml version="1.0"?><FictionBook '
        'xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><body><section>'
        f"{words}</section></body></FictionBook>"
    )
    make = {
        "epub": lambda path: epub(path, body=[words]),
        "fb2": lambda path: path.write_text(fb2),
        "mobi": lambda path: mobi(path, page),
        "pdf": pdf,
        "prc": lambda path: mobi(path, page),
        "text": lambda path: path.write_text("one two three"),
        "txt": lambda path: path.write_text("one two three"),
    }
    opens = recipe.load("sdl_reader").app.opens
    assert opens and opens["folder"] == "Books"
    assert sorted(opens["types"]) == sorted(make)
    for kind in opens["types"]:
        path = tmp_path / f"Book.{kind}"
        make[kind](path)
        with launch(tmp_path / kind, path) as sim:
            start = "p0l0 of" if kind == "pdf" else "one two three"
            assert wait_page(sim).words.startswith(start), kind
