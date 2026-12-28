"""Driving Reader under HostSim, and making the books it is to open.

Build it first: uv run mogrix y2 build sdl_reader --target host

    book = epub(tmp_path / "Book.epub", chapters=3)
    with launch(tmp_path / "home", book) as sim:
        page = wait_page(sim)              # page.words, "Chapter 1 ..."
        page = after(sim, lambda: sim.wheel(1))
        hold(sim)                          # the settings

With READER_TELL set, the program writes a line for each page it draws, with
where that is and its words. `wait_page` and `after` read them.
"""

from __future__ import annotations

import os
import re
import struct
import time
import zipfile
from pathlib import Path
from typing import NamedTuple

from mogrix.y2.hostsim import BACK, SELECT, HostSim
from mogrix.y2.recipe import WORK, prefix_dir
from tests.y2.puzhelpers import (  # noqa: F401 (some are for the tests)
    changed,
    same,
    wait_for,
    wait_picture,
    wait_until,
)

WIDTH, HEIGHT, FOOTER = 480, 360, 24
#: Seconds to wait for one thing the program does.
LIMIT = 5.0
#: Longer than the time after which a held Select opens the settings.
HOLD = 0.7
#: The controls of the settings, in order.
FONT, SIZE, COLORS, GO_TO, RESET = range(5)

_LINE = re.compile(r"page (\d+)\.(\d+) of (-?\d+), ([\d.]+): ?(.*)")


class Page(NamedTuple):
    chapter: int  # from 0
    page: int  # from 0, in the chapter
    pages: int  # in the whole book, or -1 while they are not counted
    part: float  # how far through the book, 0 to 1
    words: str  # all of them


def app_folder() -> Path:
    """The host prefix, which must hold the built program."""
    prefix = prefix_dir("host")
    if not (prefix / "bin" / "sdl_reader").is_file():
        raise RuntimeError(
            f"Reader is not built in {prefix}: run "
            "`uv run mogrix y2 build sdl_reader --target host`"
        )
    return prefix


def launch(home, document=None, env=None) -> HostSim:
    """Start the program. Use the result in a `with` statement."""
    folder = app_folder()
    return HostSim(
        [folder / "bin" / "sdl_reader"], home, document=document,
        env={"MOGRIX_APP_DIR": str(folder), "READER_TELL": "1"} | (env or {}),
    )


def shown(sim: HostSim) -> list[Page]:
    """The pages drawn so far in this home folder's last run."""
    lines = sim.log_path.read_text(errors="replace").splitlines()
    found = [_LINE.fullmatch(line) for line in lines]
    return [
        Page(int(m[1]), int(m[2]), int(m[3]), float(m[4]), " ".join(m[5].split()))
        for m in found if m
    ]


def wait_page(sim: HostSim, ready=lambda page: True, timeout=LIMIT) -> Page:
    """The last page drawn, once there is one that is `ready`."""
    wait_until(
        "such page",
        lambda: sim.returncode is not None or (shown(sim) and ready(shown(sim)[-1])),
        timeout,
    )
    assert sim.returncode is None, f"it ended with {sim.returncode}"
    return shown(sim)[-1]


def after(sim: HostSim, action, timeout=LIMIT) -> Page:
    """Do `action`, and give the page drawn for it."""
    before = len(shown(sim))
    action()
    wait_until("new page", lambda: len(shown(sim)) > before, timeout)
    return shown(sim)[-1]


def hold(sim: HostSim) -> bytes:
    """Hold Select until the settings open. Their picture."""
    before = sim.latest_frame()
    sim.key(SELECT, True)
    time.sleep(HOLD)
    sim.key(SELECT, False)
    wait_for(sim, "settings", lambda frame: not same(frame, before))
    return sim.wait_stable(quiet=0.2, timeout=LIMIT)


def step(sim: HostSim, clicks: int) -> bytes:
    """Turn the wheel in the settings. The picture once that is drawn."""
    sim.wheel(clicks)
    time.sleep(0.05)
    return sim.wait_stable(quiet=0.15, timeout=LIMIT)


def press(sim: HostSim, code=SELECT) -> bytes:
    sim.tap(code)
    time.sleep(0.05)
    return sim.wait_stable(quiet=0.15, timeout=LIMIT)


def choose(sim: HostSim, control: int, clicks: int) -> None:
    """From the page: in the settings, move a control by some clicks."""
    hold(sim)
    step(sim, control)
    press(sim)
    step(sim, clicks)
    press(sim)


def close_settings(sim: HostSim) -> None:
    changed(sim, lambda: sim.tap(BACK), "page after the settings")


def words(chapter: int, count: int) -> str:
    """Text in which each word is found once: c3w17 is word 17 of chapter 3."""
    return " ".join(f"c{chapter}w{n}" for n in range(count))


def first_word(page: Page) -> tuple[int, int]:
    """The chapter and number of the first word made by `words`."""
    found = re.search(r"c(\d+)w(\d+)", page.words)
    assert found, f"no word in {page}"
    return int(found[1]), int(found[2])


def epub(path, chapters=3, count=600, body=None, css="", extra=None) -> Path:
    """An EPUB. Chapter n is a heading and `count` words, or `body[n]`."""
    path = Path(path)
    if body is None:
        body = [
            f"<h1>Chapter {n + 1}</h1>"
            + "".join(
                f"<p>{part}</p>" for part in _paragraphs(words(n, count))
            )
            for n in range(chapters)
        ]
    items = "".join(
        f'<item id="c{n}" href="c{n}.xhtml" media-type="application/xhtml+xml"/>'
        for n in range(len(body))
    )
    spine = "".join(f'<itemref idref="c{n}"/>' for n in range(len(body)))
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as book:
        book.writestr("mimetype", "application/epub+zip", zipfile.ZIP_STORED)
        book.writestr(
            "META-INF/container.xml",
            '<?xml version="1.0"?><container version="1.0" '
            'xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles>'
            '<rootfile full-path="b/book.opf" '
            'media-type="application/oebps-package+xml"/></rootfiles></container>',
        )
        book.writestr(
            "b/book.opf",
            '<?xml version="1.0"?><package version="2.0" '
            'xmlns="http://www.idpf.org/2007/opf"><metadata '
            'xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Made by a test'
            f"</dc:title></metadata><manifest>{items}</manifest>"
            f"<spine>{spine}</spine></package>",
        )
        for n, text in enumerate(body):
            book.writestr(
                f"b/c{n}.xhtml",
                '<?xml version="1.0" encoding="utf-8"?>'
                '<html xmlns="http://www.w3.org/1999/xhtml"><head><title/>'
                f"<style>{css}</style></head><body>{text}</body></html>",
            )
        for name, data in (extra or {}).items():
            book.writestr(name, data)
    return path


def pdf(path, pages=3, lines=45, size=(595, 842), margin=60) -> Path:
    """A PDF. Page n holds the lines "p3l0 of the page", "p3l1 of the page"."""
    width, height = size
    objects = ["<< /Type /Catalog /Pages 2 0 R >>", "",
               "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"]
    kids = []
    for n in range(pages):
        text = f"BT /F1 12 Tf 15 TL {margin} {height - margin - 12} Td " + "".join(
            f"(p{n}l{line} of the page, and this is where its line ends) Tj T* "
            for line in range(lines)
        ) + "ET"
        objects.append(f"<< /Length {len(text)} >>\nstream\n{text}\nendstream")
        objects.append(
            f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] "
            f"/Contents {len(objects)} 0 R /Resources << /Font << /F1 3 0 R >> >> >>"
        )
        kids.append(f"{len(objects)} 0 R")
    objects[1] = f"<< /Type /Pages /Count {pages} /Kids [{' '.join(kids)}] >>"
    data, offsets = b"%PDF-1.4\n", []
    for number, body in enumerate(objects, 1):
        offsets.append(len(data))
        data += f"{number} 0 obj\n{body}\nendobj\n".encode()
    table = "".join(f"{at:010} 00000 n \n" for at in offsets)
    data += (
        f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n{table}trailer\n"
        f"<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{len(data)}\n%%EOF\n"
    ).encode()
    Path(path).write_bytes(data)
    return Path(path)


def mobi(path, html: str, encryption=0) -> Path:
    """A MOBI of the simplest kind: text that is not compressed."""
    text = html.encode()
    parts = [text[at : at + 4096] for at in range(0, len(text), 4096)]
    head = struct.pack(
        ">HHIHHHH", 1, 0, len(text), len(parts), 4096, encryption, 0
    ) + b"MOBI" + struct.pack(">III", 232, 2, 65001) + bytes(216)
    records = [head, *parts]
    data = b"Made by a test".ljust(32, b"\0") + bytes(28) + b"BOOKMOBI"
    data += struct.pack(">IIH", 0, 0, len(records))
    at = len(data) + 8 * len(records) + 2
    for number, record in enumerate(records):
        data += struct.pack(">II", at, number)
        at += len(record)
    Path(path).write_bytes(data + b"\0\0" + b"".join(records))
    return Path(path)


def cpu(sim: HostSim) -> float:
    """The seconds of processor time that the program has used."""
    fields = Path(f"/proc/{sim.pid}/stat").read_text().rpartition(")")[2].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def peak_memory(sim: HostSim) -> int:
    """The most memory it has held so far, in MB."""
    status = Path(f"/proc/{sim.pid}/status").read_text()
    return int(re.search(r"VmHWM:\s*(\d+) kB", status)[1]) // 1024


def _paragraphs(text: str, length=80) -> list[str]:
    parts = text.split(" ")
    return [" ".join(parts[at : at + length]) for at in range(0, len(parts), length)]


def luminance(pixel) -> float:
    return 0.2126 * pixel[0] + 0.7152 * pixel[1] + 0.0722 * pixel[2]


def inked(frame: bytes, box=(0, 0, WIDTH, HEIGHT - FOOTER)) -> tuple | None:
    """The smallest box around what differs from the paper: x0, y0, x1, y1."""
    paper = frame[:3]
    x0, y0, x1, y1 = box
    columns, rows = [], []
    for y in range(y0, y1):
        for x in range(x0, x1):
            at = (y * WIDTH + x) * 4
            if any(abs(a - b) > 40 for a, b in zip(frame[at : at + 3], paper)):
                columns.append(x)
                rows.append(y)
    if not rows:
        return None
    return min(columns), min(rows), max(columns) + 1, max(rows) + 1


def page_of(frame: bytes) -> bytes:
    """The part of the picture above the line that shows how far one is."""
    return frame[: (HEIGHT - FOOTER) * WIDTH * 4]


def save_picture(sim: HostSim, name: str, frame=None) -> Path:
    path = WORK / "shots" / "reader" / f"{name}.png"
    path.parent.mkdir(parents=True, exist_ok=True)
    sim.save_png(path, frame)
    return path
