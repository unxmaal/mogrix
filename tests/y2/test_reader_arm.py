"""Reader as the player gets it: the ARM bundle, with what it needs and no
more, started under qemu.

Build it first: uv run mogrix y2 build sdl_reader --target arm
"""

from __future__ import annotations

import io
import json
import os
import tarfile

import pytest

from mogrix.y2.bundle import bundle_app, bundle_for_test
from mogrix.y2.hostsim import HostSim
from mogrix.y2.recipe import WORK, prefix_dir
from tests.y2.readerhelpers import after, epub, save_picture, wait_page

QEMU = WORK / "bin" / "qemu-arm-static"
ROOTFS = WORK / "rootfs"
PROGRAM = "bin/sdl_reader"
FONTS = ("Inter", "JetBrains Mono", "Noto Serif Condensed", "Roboto")


@pytest.fixture
def bundle(tmp_path, monkeypatch):
    """The manifest, and the folder of the unpacked app. Making a bundle checks
    that each library it needs is in it or on the player."""
    program = prefix_dir("arm") / PROGRAM
    assert program.is_file(), f"build Reader for ARM first: {program} is missing"
    keys = bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    made = bundle_app("sdl_reader", "arm", say=lambda text: None)
    try:
        data = made.path.read_bytes()
    finally:
        made.path.unlink()  # signed with a key that is thrown away
    print(f"the bundle has {len(data)} bytes")
    with tarfile.open(fileobj=io.BytesIO(data[16384:]), mode="r:gz") as tar:
        tar.extractall(tmp_path / "app", filter="data")
    return json.loads(data[8256:16384]), tmp_path / "app"


def files(folder):
    return {
        path.relative_to(folder).as_posix(): path.stat().st_size
        for path in folder.rglob("*") if path.is_file()
    }


def test_the_bundle_holds_what_it_needs_and_no_more(bundle):
    manifest, app = bundle
    assert (manifest["id"], manifest["name"], manifest["arch"]) == (
        "reader", "Reader", "armv7hf"
    )
    assert "sound" not in manifest
    assert manifest["opens"] == {
        "folder": "Books",
        "types": ["epub", "fb2", "mobi", "pdf", "prc", "text", "txt"],
    }
    found = files(app)
    texts = {name for name in found if name.startswith("licenses/")}
    fonts = {f"share/reader/fonts/{name}.ttf" for name in FONTS}
    fonts |= {f"share/reader/fonts/bold/{name}.ttf" for name in FONTS}
    libraries = {name for name in found if name.startswith("lib/")}
    fonts |= {f"share/reader/look/Jost-{name}.ttf" for name in ("Bold", "Medium")}
    assert set(found) - texts - libraries == {PROGRAM} | fonts
    assert all("SDL2" in name for name in libraries)
    # MuPDF with all its fonts made this 54 MB.
    assert found[PROGRAM] < 12_000_000
    assert sum(found.values()) < 18_000_000


def test_all_licences_are_in_the_bundle(bundle):
    _, app = bundle
    found = "\n".join(
        path.read_text(errors="replace") for path in (app / "licenses").rglob("*")
        if path.is_file()
    )
    for words in (
        "GNU AFFERO GENERAL PUBLIC LICENSE", "SIL OPEN FONT LICENSE",
        "The Inter Project Authors", "The Jost Project Authors",
        "The FreeType Project",
        "HarfBuzz", "Independent JPEG Group", "Jean-loup Gailly", "OpenJPEG",
        "jbig2dec", "Grigori Goronzy", "Kalle Kaukonen",
        "Florian Loitsch", "Micha Mettke",
    ):
        assert words.lower() in found.lower(), words
    assert (app / "licenses/mupdf/thirdparty/gumbo-parser/COPYING").is_file()


def test_the_player_s_program_reads_a_book(bundle, tmp_path):
    _, app = bundle
    assert os.access(QEMU, os.X_OK), f"{QEMU} is missing"
    argv = [QEMU, "-L", ROOTFS, app / PROGRAM]
    env = {"MOGRIX_APP_DIR": str(app), "READER_TELL": "1"}
    book = epub(tmp_path / "Book.epub")
    with HostSim(argv, tmp_path / "home", env=env, document=book) as sim:
        assert wait_page(sim, timeout=20).words.startswith("Chapter 1 c0w0")
        assert after(sim, lambda: sim.wheel(4), timeout=20).page == 4
        save_picture(sim, "arm", sim.wait_stable(quiet=0.5, timeout=20))
        assert sim.close() == 0
