"""The app for the recordings of a Zoom L-20, in the pretend player.

A folder is the SD card, and the player's own code hands out its files. The
recordings are made up: each track has a tone of its own, so the sound tells
which tracks are heard.

Build first:
    uv run mogrix y2 build session --target host
    uv run mogrix y2 build session --target arm
    cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml
"""

from __future__ import annotations

import array
import io
import json
import math
import os
import struct
import subprocess
import tarfile
import time
from pathlib import Path

import pytest

from mogrix.y2 import recipe as recipes
from mogrix.y2.bundle import bundle_app, bundle_for_test
from mogrix.y2.hostsim import PLAY_PAUSE, SELECT, HostSim
from tests.y2.puzhelpers import is_flat, wait_for
from tests.y2.test_spotify import INSTALLER, QEMU, ROOTFS

PROGRAM = "bin/session"
RATE = 48000  # of the recordings
PLAYED = 44100  # of the player
MASTER = 500
TRACKS = [f"TRACK{n:02}" for n in range(1, 17)] + ["TRACK17_18", "TRACK19_20"]
TONES = {name: 1100 + 100 * n for n, name in enumerate(TRACKS)}
CRATES = {
    "ab_glyph": ["LICENSE"],
    "ab_glyph_rasterizer": ["LICENSE"],
    "itoa": ["LICENSE-APACHE", "LICENSE-MIT"],
    "libc": ["LICENSE-APACHE", "LICENSE-MIT"],
    "memchr": ["COPYING", "LICENSE-MIT", "UNLICENSE"],
    "owned_ttf_parser": ["LICENSE"],
    "serde_core": ["LICENSE-APACHE", "LICENSE-MIT"],
    "serde_json": ["LICENSE-APACHE", "LICENSE-MIT"],
    "ttf-parser": ["LICENSE-APACHE", "LICENSE-MIT"],
    "zmij": ["LICENSE-MIT"],
}
LOOK = ["LICENSE", "font/LICENSE-Jost", "font/LICENSE-DejaVu"]
LICENCES = {f"y2-mosaic/{name}" for name in LOOK} | {
    f"vendor/{crate}/{name}" for crate, names in CRATES.items() for name in names
}


def built(target="host") -> Path:
    one = recipes.load("session")
    prefix = recipes.prefix_dir(target)
    assert (prefix / one.app.exec).is_file(), (
        f"build {one.name} for {target} first: {prefix / one.app.exec} is missing"
    )
    return prefix


def tone(hertz: int, channels: int, seconds: int, loud: float) -> bytes:
    """A 24-bit WAV file. A whole number of hertz makes each second the same."""
    second = b"".join(
        int(loud * 8388607 * math.sin(2 * math.pi * hertz * n / RATE)).to_bytes(
            3, "little", signed=True
        ) * channels
        for n in range(RATE)
    )
    size = len(second) * seconds
    form = struct.pack(
        "<HHIIHH", 1, channels, RATE, RATE * channels * 3, channels * 3, 24
    )
    return (
        b"RIFF" + struct.pack("<I", 36 + size) + b"WAVEfmt " + struct.pack("<I", 16)
        + form + b"data" + struct.pack("<I", size) + second * seconds
    )


@pytest.fixture(scope="module")
def card(tmp_path_factory):
    card = tmp_path_factory.mktemp("card")
    folder = card / "261228_201500"
    folder.mkdir()
    (folder / "MASTER.WAV").write_bytes(tone(MASTER, 2, 60, 0.4))
    for name, hertz in TONES.items():
        channels = 2 if "_" in name else 1
        (folder / f"{name}.WAV").write_bytes(tone(hertz, channels, 60, 0.04))
    return card


def heard(sim: HostSim) -> set[int]:
    """The tones in the next half second of sound."""
    since, _ = sim.wait_sound(timeout=10)
    time.sleep(0.8)
    pcm = b"".join(data for at, data in sim.played() if at >= since)
    left = array.array("h", pcm[: PLAYED * 2])[::2]

    def strength(hertz):
        turn = 2 * math.cos(2 * math.pi * hertz / PLAYED)
        one = two = 0.0
        for value in left:
            one, two = value + turn * one - two, one
        power = one * one + two * two - turn * one * two
        return 2 * math.sqrt(max(power, 0.0)) / len(left) / 32768

    return {hertz for hertz in (MASTER, *TONES.values()) if strength(hertz) > 0.002}


def held(sim: HostSim) -> list[str]:
    links = (os.readlink(f) for f in Path(f"/proc/{sim.pid}/fd").iterdir())
    return [name for name in links if name.endswith(".WAV")]


def settled(sim: HostSim) -> bytes:
    wait_for(sim, "a page", lambda f: not is_flat(f))
    return sim.wait_stable(quiet=0.5, timeout=20)


def start(home: Path, card=None, app=None, before=()) -> HostSim:
    home.mkdir()
    program = str((app or built()) / PROGRAM)
    return HostSim([*before, program], home, sound=True, reads=True, card=card)


def test_the_master_and_then_all_tracks_are_heard(tmp_path, card):
    with start(tmp_path / "home", card) as sim:
        settled(sim)
        sim.tap(PLAY_PAUSE)
        assert heard(sim) == {MASTER}
        sim.tap(SELECT)  # the menu, whose first row is the rough mix
        time.sleep(0.5)
        sim.tap(SELECT)
        time.sleep(1)  # what waits in the pipe is still the master
        assert heard(sim) == set(TONES.values())
        assert sim.close() == 0


def test_it_lets_go_of_a_card_that_is_lent(tmp_path, card):
    with start(tmp_path / "home", card) as sim:
        recordings = settled(sim)
        sim.tap(PLAY_PAUSE)
        heard(sim)
        assert held(sim)
        sim.lend_card()
        time.sleep(2.5)  # an app that kept a file would have been closed by now
        assert held(sim) == []
        assert settled(sim) != recordings
        sim.insert_card(card)
        time.sleep(1)
        settled(sim)
        sim.tap(PLAY_PAUSE)
        assert heard(sim) == {MASTER}
        assert sim.close() == 0


def test_it_waits_for_a_card(tmp_path, card):
    with start(tmp_path / "home") as sim:
        empty = settled(sim)
        sim.insert_card(card)
        wait_for(sim, "the recordings", lambda f: f != empty)
        assert sim.close() == 0


# ---- the bundle ----


def bundled(tmp_path, monkeypatch, target="host"):
    """The manifest and the files of a bundle, which is then removed."""
    built(target)
    keys = bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    made = bundle_app("session", target, say=lambda text: None)
    try:
        data = made.path.read_bytes()
        if target == "host":
            assert INSTALLER.is_file(), f"build the installer first: {INSTALLER}"
            done = subprocess.run(
                [str(INSTALLER), "--root", str(tmp_path / "apps"), "--key",
                 str(keys.public_key), "install", str(made.path)],
                capture_output=True, text=True, timeout=60,
            )
            assert done.returncode == 0, done.stderr
    finally:
        made.path.unlink()  # signed with a key that is thrown away
    manifest = json.loads(data[8256:16384])
    with tarfile.open(fileobj=io.BytesIO(data[16384:]), mode="r:gz") as tar:
        files = {
            m.name: tar.extractfile(m).read() for m in tar.getmembers() if m.isfile()
        }
    return manifest, files


def test_the_bundle_is_one_program_that_reads_the_card(tmp_path, monkeypatch):
    manifest, files = bundled(tmp_path, monkeypatch)
    assert (manifest["id"], manifest["name"], manifest["exec"]) == (
        "session", "Session", PROGRAM
    )
    assert (manifest["sound"], manifest["reads"]) == (True, "sd")
    assert set(files) == {PROGRAM} | {f"licenses/session/{n}" for n in LICENCES}
    assert all(text.strip() for text in files.values())


def test_it_builds_for_the_player(tmp_path, monkeypatch, card):
    manifest, files = bundled(tmp_path, monkeypatch, "arm")
    assert manifest["arch"] == "armv7hf"
    # A 32-bit ARM program.
    program = files[PROGRAM]
    assert program[:5] == b"\x7fELF\x01" and program[18:20] == b"\x28\0"
    app = tmp_path / "app"
    (app / "bin").mkdir(parents=True)
    (app / PROGRAM).write_bytes(program)
    (app / PROGRAM).chmod(0o755)
    assert os.access(QEMU, os.X_OK), f"{QEMU} is missing"
    emulated = [str(QEMU), "-L", str(ROOTFS)]
    with start(tmp_path / "home", card, app, emulated) as sim:
        settled(sim)
        sim.tap(PLAY_PAUSE)
        assert heard(sim) == {MASTER}
        assert sim.close() == 0
