"""The news app in the pretend player, never with a real network.

Every start goes through OFFLINE (see test_spotify.py), and a script of the
test's own stands in for the system's curl. On the player the host copies the
owner's list of feeds into the app's HOME; HostSim does not, so the tests write
it there.

Build first:
    uv run mogrix y2 build news --target host
    uv run mogrix y2 build news --target arm
    cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml
"""

from __future__ import annotations

import io
import json
import os
import subprocess
import tarfile
import time
from contextlib import contextmanager
from pathlib import Path

from mogrix.y2 import recipe as recipes
from mogrix.y2.bundle import bundle_app, bundle_for_test
from mogrix.y2.hostsim import BACK, SELECT, HostSim
from tests.y2.puzhelpers import is_flat, wait_for
from tests.y2.test_spotify import INSTALLER, OFFLINE, QEMU, ROOTFS

PROGRAM = "bin/y2-news"
FEEDS = "news_feeds"
SHOTS = recipes.WORK / "shots" / "news"
BUILT_IN = 4

# In place of curl. It notes the address, the last argument, and answers as the
# app asks curl to: the feed on stdout, then three lines on stderr.
CURL = """#!/bin/sh
for url; do :; done
echo "$url" >>"$HOME/asked"
cat <<END
<rss><channel><title>Test feed</title><item><title>Headline of $url</title>
<guid>$url</guid><pubDate>Mon, 28 Dec 2026 10:00:00 GMT</pubDate>
<description>The text of the article, which is long enough for a line or two on
the screen of the player.</description></item></channel></rss>
END
printf '200\\ntext/xml; charset=utf-8\\n\\n' >&2
"""
# A server that never answers. It notes the process that waits for it.
HANGING = """#!/bin/sh
echo $$ >>"$HOME/hanging"
exec sleep 600
"""

LICENCES = {
    "LICENSE",
    "font/LICENSE-DejaVu",
    "font/LICENSE-Jost",
    "font/LICENSE-Noto",
    "vendor/ab_glyph/LICENSE",
    "vendor/ab_glyph_rasterizer/LICENSE",
    "vendor/cfg-if/LICENSE-APACHE",
    "vendor/cfg-if/LICENSE-MIT",
    "vendor/encoding_rs/COPYRIGHT",
    "vendor/encoding_rs/LICENSE-APACHE",
    "vendor/encoding_rs/LICENSE-MIT",
    "vendor/encoding_rs/LICENSE-WHATWG",
    "vendor/itoa/LICENSE-APACHE",
    "vendor/itoa/LICENSE-MIT",
    "vendor/libc/LICENSE-APACHE",
    "vendor/libc/LICENSE-MIT",
    "vendor/memchr/COPYING",
    "vendor/memchr/LICENSE-MIT",
    "vendor/memchr/UNLICENSE",
    "vendor/owned_ttf_parser/LICENSE",
    "vendor/ryu/LICENSE-APACHE",
    "vendor/ryu/LICENSE-BOOST",
    "vendor/scopeguard/LICENSE-APACHE",
    "vendor/scopeguard/LICENSE-MIT",
    "vendor/serde_core/LICENSE-APACHE",
    "vendor/serde_core/LICENSE-MIT",
    "vendor/serde_json/LICENSE-APACHE",
    "vendor/serde_json/LICENSE-MIT",
    "vendor/ttf-parser/LICENSE-APACHE",
    "vendor/ttf-parser/LICENSE-MIT",
}


def built(target="host") -> Path:
    """The prefix in which the app must have been built."""
    one = recipes.load("news")
    prefix = recipes.prefix_dir(target)
    assert (prefix / one.app.exec).is_file(), (
        f"build {one.name} for {target} first: {prefix / one.app.exec} is missing"
    )
    return prefix


@contextmanager
def launch(home: Path, curl: str = CURL, app=None, before=()):
    """The app with no network and with `curl` as the system's curl."""
    app = app or built()
    tools = home.parent / "tools"
    tools.mkdir(exist_ok=True)
    (tools / "curl").write_text(curl)
    (tools / "curl").chmod(0o755)
    home.mkdir(exist_ok=True)
    with HostSim(
        [*OFFLINE, *before, str(app / PROGRAM)], home,
        env={"MOGRIX_APP_DIR": str(app), "PATH": f"{tools}:/usr/bin:/bin"},
    ) as sim:
        yield sim


def settled(sim: HostSim) -> bytes:
    wait_for(sim, "a page", lambda f: not is_flat(f))
    return sim.wait_stable(quiet=1.0, timeout=20)


def asked(home: Path) -> list[str]:
    file = home / "asked"
    return sorted(file.read_text().split()) if file.is_file() else []


def alive(pid: int) -> bool:
    try:
        text = Path(f"/proc/{pid}/stat").read_text()
    except FileNotFoundError:
        return False
    return text.rsplit(")", 1)[1].split()[0] != "Z"


def save_picture(sim: HostSim, name: str, frame: bytes) -> None:
    SHOTS.mkdir(parents=True, exist_ok=True)
    sim.save_png(SHOTS / f"{name}.png", frame)


def test_it_starts_without_a_list_of_feeds(tmp_path):
    """The host starts it when the owner has copied none: it has its own four."""
    home = tmp_path / "home"
    with launch(home) as sim:
        save_picture(sim, "headlines", settled(sim))
        assert sim.close() == 0
    assert len(asked(home)) == BUILT_IN
    assert all(url.startswith("https://") for url in asked(home))


def test_the_owners_list_is_used_instead(tmp_path):
    home = tmp_path / "home"
    home.mkdir()
    (home / FEEDS).write_text(
        "https://one.invalid/feed My feed\r\nhttps://two.invalid/rss\r\n"
    )
    with launch(home) as sim:
        settled(sim)
        assert sim.close() == 0
    assert asked(home) == ["https://one.invalid/feed", "https://two.invalid/rss"]


def test_an_article_opens_and_back_leaves(tmp_path):
    with launch(tmp_path / "home") as sim:
        headlines = settled(sim)
        sim.tap(SELECT)
        wait_for(sim, "the article", lambda f: f != headlines)
        article = settled(sim)
        save_picture(sim, "article", article)
        sim.tap(BACK)
        wait_for(sim, "the headlines", lambda f: f != article)
        settled(sim)
        sim.wheel(1)
        settled(sim)
        assert sim.close() == 0


def test_what_was_read_is_there_without_a_network(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        first = settled(sim)
        assert sim.close() == 0
    (home / "asked").unlink()
    with launch(home, "#!/bin/sh\nexit 6\n") as sim:
        again = settled(sim)
        assert sim.close() == 0
    # The heading's right half has the time of the last update.
    rows = 60 * 480 * 4
    assert again[rows:] == first[rows:]
    assert asked(home) == []


def test_no_network_says_so_and_closes_in_time(tmp_path):
    with launch(tmp_path / "home", "#!/bin/sh\nexit 6\n") as sim:
        save_picture(sim, "no-network", settled(sim))
        started = time.monotonic()
        assert sim.close() == 0
        assert time.monotonic() - started < 1.0


def test_it_closes_while_a_server_hangs_and_leaves_nothing(tmp_path):
    home = tmp_path / "home"
    with launch(home, HANGING) as sim:
        settled(sim)
        end = time.monotonic() + 10
        while len((home / "hanging").read_text().split()) < BUILT_IN:
            assert time.monotonic() < end, "not all four were asked"
            time.sleep(0.02)
        started = time.monotonic()
        assert sim.close() == 0
        assert time.monotonic() - started < 1.0
    waiting = [int(pid) for pid in (home / "hanging").read_text().split()]
    end = time.monotonic() + 2
    while any(map(alive, waiting)):
        assert time.monotonic() < end, "a curl outlived the app"
        time.sleep(0.02)


# ---- the bundle ----


def bundled(tmp_path, monkeypatch, target="host"):
    """The manifest and the files of a bundle, which is then removed."""
    built(target)
    keys = bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    made = bundle_app("news", target, say=lambda text: None)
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


def test_the_bundle_is_one_silent_program(tmp_path, monkeypatch):
    """Installed by the real installer, which refuses what the player would."""
    manifest, files = bundled(tmp_path, monkeypatch)
    assert (manifest["id"], manifest["name"], manifest["exec"]) == (
        "news", "News", PROGRAM
    )
    assert "sound" not in manifest
    assert manifest["key_file"] == FEEDS
    texts = {n for n in files if n.startswith("licenses/")}
    assert set(files) - texts == {PROGRAM}
    assert texts == {f"licenses/news/{n}" for n in LICENCES}
    assert all(files[n].strip() for n in texts)


def test_it_builds_for_the_player(tmp_path, monkeypatch):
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
    home = tmp_path / "home"
    emulated = [str(QEMU), "-L", str(ROOTFS)]
    with launch(home, app=app, before=emulated) as sim:
        save_picture(sim, "arm", settled(sim))
        assert sim.close() == 0
    assert len(asked(home)) == BUILT_IN
