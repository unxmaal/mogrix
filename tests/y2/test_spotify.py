"""The Spotify app in the pretend player, never with a network.

The app fetches Spotify's own player, Soloist, when it has none and has a key
for it. Every start here goes through
OFFLINE, which has a network of its own with nothing in it and refuses to go on
in any other, and hides /media, where the player's storage and SD card are.

The app reads its key only from its HOME. On the player the host copies it there
before each start; HostSim does not, so the tests write a fake key there.

Where a test needs the app to have a player, a short script of our own stands
in for it. No Soloist and no key is used: a key file holds "not-a-key".

Build first:
    uv run mogrix y2 build spotify --target host
    uv run mogrix y2 build spotify --target arm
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
from mogrix.y2.hostsim import SELECT, HostSim
from tests.y2.puzhelpers import is_flat, wait_for

INSTALLER = (
    Path(__file__).resolve().parents[2]
    / "targets/y2/apphost/target/debug/mogrix-app"
)
SHOTS = recipes.WORK / "shots" / "A21"
QEMU = recipes.WORK / "bin" / "qemu-arm-static"
ROOTFS = recipes.WORK / "rootfs"
KEY_FILE = "spotify_soloist_key"

# Goes on only where the one network device is an unconnected loopback.
GUARD = (
    "set -e; "
    '[ "$(tail -n +3 /proc/self/net/dev | cut -d: -f1 | tr -d " ")" = lo ] || '
    '{ echo "refused: there is a network" >&2; exit 97; }; '
    'mount -t tmpfs none /media; exec "$@"'
)
OFFLINE = ["/usr/bin/unshare", "-rnm", "/bin/sh", "-c", GUARD, "offline"]

STAND_IN = """#!/bin/sh
# A stand-in of the test's own. It is not Soloist and holds nothing of it.
case "$1" in
--version) echo "soloist 0 build 1 (a stand-in)";;
setup-api-key) read -r key; printf %s "$key" >"$HOME/key-given";;
*) echo $$ >"$HOME/running"; trap '' TERM
   while [ ! -e "$HOME/stop" ]; do sleep 0.05; done; exit 1;;
esac
"""

# Stand-ins that hang: one never ends when asked its version, one runs and
# never answers on its port. Each writes the number of the process that hangs.
NO_VERSION = """#!/bin/sh
case "$1" in
--version) echo $$ >"$HOME/hanging"; exec sleep 600;;
setup-api-key) read -r key;;
esac
"""
NO_ANSWER = """#!/bin/sh
case "$1" in
--version) echo "soloist 0 build 1 (a stand-in)";;
setup-api-key) read -r key;;
*) exec /usr/bin/python3 -I -c '
import os, socket, time
home = os.environ["HOME"]
server = socket.create_server(("127.0.0.1", 0))
with open(home + "/data/ws.port", "w") as port:
    port.write(str(server.getsockname()[1]))
asked = server.accept()[0]
asked.recv(1024)
with open(home + "/hanging", "w") as file:
    file.write(str(os.getpid()))
time.sleep(600)
';;
esac
"""
# In place of curl: it notes that it was run and fetches nothing.
NO_FETCH = """#!/bin/sh
echo "$*" >>"$HOME/fetched"
exit 6
"""

LICENCES = {
    "LICENSE",
    "font/LICENSE-DejaVu",
    "font/LICENSE-Jost",
    "vendor/ab_glyph/LICENSE",
    "vendor/ab_glyph_rasterizer/LICENSE",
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
    "vendor/serde_core/LICENSE-APACHE",
    "vendor/serde_core/LICENSE-MIT",
    "vendor/serde_json/LICENSE-APACHE",
    "vendor/serde_json/LICENSE-MIT",
    "vendor/ttf-parser/LICENSE-APACHE",
    "vendor/ttf-parser/LICENSE-MIT",
}
PROGRAMS = {"bin/y2-spotify", "lib/libpulse.so.0"}
# Where older versions of the app also looked for a key.
ELSEWHERE = ("/media/internal", "/media/sd")

_ROW = 480 * 4


def built(target="host") -> Path:
    """The prefix in which the app must have been built."""
    one = recipes.load("spotify")
    prefix = recipes.prefix_dir(target)
    assert (prefix / one.app.exec).is_file(), (
        f"build {one.name} for {target} first: {prefix / one.app.exec} is missing"
    )
    return prefix


@contextmanager
def launch(home, app=None, before=()):
    """The app in `app`, or else in the host prefix, with no network."""
    app = app or built()
    with HostSim(
        [*OFFLINE, *before, str(app / "bin/y2-spotify")], home,
        env={"MOGRIX_APP_DIR": str(app)}, sound=True,
    ) as sim:
        yield sim


def keyed(home: Path) -> Path:
    """A home with a key file and no player."""
    home.mkdir(parents=True, exist_ok=True)
    (home / KEY_FILE).write_text("not-a-key")
    return home


def stand_in(home: Path, key: str | None = None, script: str = STAND_IN) -> Path:
    program = home / "bin/soloist"
    program.parent.mkdir(parents=True)
    program.write_text(script)
    program.chmod(0o755)
    if key is not None:
        (home / KEY_FILE).write_text(key)
    return home


def settled(sim: HostSim) -> bytes:
    wait_for(sim, "a page", lambda f: not is_flat(f))
    return sim.wait_stable(quiet=1.0, timeout=20)


def title(frame: bytes) -> bytes:
    """The orange bar that holds the heading of a message."""
    return frame[86 * _ROW : 138 * _ROW]


def until(what, ready, seconds=10.0):
    end = time.monotonic() + seconds
    while not ready():
        assert time.monotonic() < end, f"timed out waiting for {what}"
        time.sleep(0.02)


def alive(pid: int) -> bool:
    try:
        state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
    except FileNotFoundError:
        return False
    return state != "Z"


def group(pgrp: int) -> list[int]:
    """The processes of a process group that have not ended."""
    found = []
    for entry in Path("/proc").glob("[0-9]*"):
        try:
            fields = (entry / "stat").read_text().rsplit(")", 1)[1].split()
        except (FileNotFoundError, ProcessLookupError):
            continue
        if int(fields[2]) == pgrp and fields[0] != "Z":
            found.append(int(entry.name))
    return found


def child(home: Path, name: str = "running") -> int:
    """The process id of the stand-in, once it has written it."""
    file = home / name
    until("the stand-in", lambda: file.is_file() and file.read_text().strip())
    return int(file.read_text())


def save_picture(sim: HostSim, name: str, frame: bytes) -> None:
    SHOTS.mkdir(parents=True, exist_ok=True)
    sim.save_png(SHOTS / f"{name}.png", frame)


def close(sim: HostSim, where: str) -> None:
    began = time.monotonic()
    assert sim.close() == 0, where
    assert time.monotonic() - began < 2, where


# ---- the app ----


def test_it_opens_and_asks_for_the_key(tmp_path):
    built()
    refused = subprocess.run(
        ["/bin/sh", "-c", GUARD, "offline", "true"], capture_output=True, text=True
    )
    assert refused.returncode == 97, refused.stderr

    # A key file that cannot be used gives the same heading, "Key needed".
    with launch(stand_in(tmp_path / "bad", key="")) as sim:
        bad = settled(sim)
        save_picture(sim, "key-unusable", bad)

    # With a key and no player it tries to fetch one, and here cannot.
    with launch(keyed(tmp_path / "first")) as sim:
        unreached = settled(sim)
        save_picture(sim, "no-network", unreached)
    assert not (tmp_path / "first/bin/soloist").exists()
    assert not (tmp_path / "first/new").exists()

    home = stand_in(tmp_path / "home")
    with launch(home) as sim:
        asked = settled(sim)
        save_picture(sim, "no-key", asked)
        assert title(asked) == title(bad) != title(unreached)
        assert asked != bad
        assert not (home / "key-given").exists()

        (home / KEY_FILE).write_text("not-a-key\n")
        sim.tap(SELECT)
        child(home)
        assert (home / "key-given").read_text() == "not-a-key"
        close(sim, "starting")


def test_it_closes_in_time(tmp_path):
    with launch(stand_in(tmp_path / "asking")) as sim:
        settled(sim)
        close(sim, "asking for the key")

    with launch(keyed(tmp_path / "first")) as sim:
        settled(sim)
        close(sim, "after a failed download")

    # A child that will not stop when asked.
    home = stand_in(tmp_path / "running", key="not-a-key")
    with launch(home) as sim:
        pid = child(home)
        settled(sim)
        close(sim, "with a child that ignores SIGTERM")
    until("the child's end", lambda: not alive(pid), 1.0)


def test_it_asks_for_the_key_before_it_downloads(tmp_path):
    curl = tmp_path / "curl"
    curl.write_text(NO_FETCH)
    curl.chmod(0o755)
    watched = ["/bin/sh", "-c", 'mount --bind "$0" /usr/bin/curl && exec "$@"',
               str(curl)]

    home = tmp_path / "no-key"
    with launch(home, before=watched) as sim:
        asked = settled(sim)
        save_picture(sim, "first-start-no-key", asked)
        close(sim, "asking for the key")
    assert not (home / "fetched").exists()

    # A key file that cannot be used gives the heading "Key needed".
    with launch(stand_in(tmp_path / "bad", key=""), before=watched) as sim:
        assert title(asked) == title(settled(sim))

    # With a key it tries, and says that it could not.
    home = keyed(tmp_path / "key")
    fetched = home / "fetched"
    with launch(home, before=watched) as sim:
        until("the download", fetched.exists)
        failed = settled(sim)
        save_picture(sim, "could-not-download", failed)
        assert title(failed) != title(asked)
        # Only a page that has given up starts again on Select.
        fetched.unlink()
        sim.tap(SELECT)
        until("another download", fetched.exists)
        close(sim, "after a failed download")


def test_it_closes_while_soloist_hangs(tmp_path):
    # The port is on the loopback of the app's own network, which must be up.
    loopback = ["/bin/sh", "-c", 'ip link set lo up && exec "$@"', "lo"]
    for name, script in (("no-version", NO_VERSION), ("no-answer", NO_ANSWER)):
        home = stand_in(tmp_path / name, key="not-a-key", script=script)
        with launch(home, before=loopback) as sim:
            pid = child(home, "hanging")
            time.sleep(0.5)  # it is the app that waits now
            close(sim, name)
            save_picture(sim, name, sim.latest_frame())
        until(f"the end of all of {name}", lambda: not alive(pid), 1.0)
        until(f"an empty group after {name}", lambda: not group(sim.pid), 1.0)


def test_it_says_where_the_key_goes(tmp_path):
    with launch(stand_in(tmp_path / "home")) as sim:
        save_picture(sim, "where-the-key-goes", settled(sim))
        close(sim, "asking for the key")
    # A picture cannot be read, so the words are looked for in the program.
    program = (built() / "bin/y2-spotify").read_bytes()
    assert b" to Internal Storage." in program
    assert b"Then open Spotify again." in program
    assert b"Copy your key to the player" not in program


def test_a_key_elsewhere_is_not_looked_for(tmp_path):
    with launch(stand_in(tmp_path / "none")) as sim:
        asked = settled(sim)

    # The folder is made in the /media of the app's own, which OFFLINE mounts.
    put = 'mkdir -p "$0" && echo not-a-key >"$0/spotify_soloist_key" && '
    copy = 'cp "$0/spotify_soloist_key" "$HOME/" && '
    for folder in ELSEWHERE:
        name = Path(folder).name
        # The control: the same file, copied home as the host does, is taken.
        home = stand_in(tmp_path / f"copied-{name}")
        with launch(home, before=["/bin/sh", "-c", put + copy + 'exec "$@"',
                                  folder]) as sim:
            child(home)
            assert (home / "key-given").read_text() == "not-a-key"
            close(sim, f"with the key of {folder} copied")

        home = stand_in(tmp_path / name)
        with launch(home, before=["/bin/sh", "-c", put + 'exec "$@"',
                                  folder]) as sim:
            found = settled(sim)
            save_picture(sim, f"key-in-{name}", found)
            assert not (home / "key-given").exists(), folder
            assert found == asked, folder
            sim.tap(SELECT)
            settled(sim)
            assert not (home / "key-given").exists(), folder
            close(sim, f"with a key in {folder}")


def test_hidden_draws_nothing(tmp_path):
    home = stand_in(tmp_path / "home", key="not-a-key")
    with launch(home) as sim:
        pid = child(home)
        shown = settled(sim)
        sim.visible(False)
        sim.wait_stable(quiet=0.5, timeout=5)
        drawn = sim.frames
        (home / "stop").touch()  # the page to show changes while hidden
        until("the child's end", lambda: not alive(pid))
        time.sleep(1.0)
        assert sim.frames == drawn
        sim.visible(True)
        after = wait_for(sim, "the new page", lambda f: f != shown)
        save_picture(sim, "stopped", after)
        close(sim, "after being hidden")


# ---- the bundle ----


def bundled(tmp_path, monkeypatch, target="host"):
    """The manifest and the files of a bundle, which is then removed."""
    built(target)
    keys = bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    made = bundle_app("spotify", target, say=lambda text: None)
    try:
        data = made.path.read_bytes()
        root = tmp_path / "apps"
        if target == "host":
            assert INSTALLER.is_file(), f"build the installer first: {INSTALLER}"
            done = subprocess.run(
                [str(INSTALLER), "--root", str(root), "--key",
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
    return manifest, files, root / "spotify" / "current"


def test_the_bundle_asks_for_sound_and_holds_the_pulse_library(
    tmp_path, monkeypatch
):
    manifest, files, app = bundled(tmp_path, monkeypatch)
    assert (manifest["id"], manifest["name"], manifest["exec"]) == (
        "spotify", "Spotify", "bin/y2-spotify"
    )
    assert manifest["sound"] is True
    library = tmp_path / "libpulse.so.0"
    library.write_bytes(files["lib/libpulse.so.0"])
    shown = subprocess.run(
        ["readelf", "-W", "-d", "--dyn-syms", str(library)],
        capture_output=True, text=True, check=True,
    ).stdout
    assert "Library soname: [libpulse.so.0]" in shown
    assert " pa_stream_write\n" in shown

    # Installed, it starts and finds that library in its own folder.
    with launch(tmp_path / "home", app) as sim:
        settled(sim)
        maps = Path(f"/proc/{sim.pid}/maps").read_text()
        found = {l.split()[-1] for l in maps.splitlines() if "libpulse" in l}
        assert found == {str((app / "lib/libpulse.so.0").resolve())}
        close(sim, "installed")


def test_the_bundle_names_its_key_file(tmp_path, monkeypatch):
    manifest, _, _ = bundled(tmp_path, monkeypatch)
    assert manifest.get("key_file") == KEY_FILE


def test_a_key_in_its_home_is_taken(tmp_path, monkeypatch):
    """The file that the bundle names, put in its HOME as the host does."""
    manifest, _, app = bundled(tmp_path, monkeypatch)
    name = manifest.get("key_file")
    assert name, "the bundle names no key file"
    home = stand_in(tmp_path / "home")
    (home / name).write_text("not-a-key\n")
    with launch(home, app) as sim:
        child(home)
        assert (home / "key-given").read_text() == "not-a-key"
        close(sim, "with its key")


def test_the_bundle_holds_the_licences(tmp_path, monkeypatch):
    _, files, _ = bundled(tmp_path, monkeypatch)
    found = {n for n in files if n.startswith("licenses/")}
    assert found == {f"licenses/spotify/{n}" for n in LICENCES}
    assert all(files[n].strip() for n in found)


def test_the_bundle_holds_nothing_of_spotify(tmp_path, monkeypatch):
    """No Soloist and no key: only our two programs and the licence texts."""
    _, files, _ = bundled(tmp_path, monkeypatch)
    others = {n for n in files if not n.startswith("licenses/spotify/")}
    assert others == PROGRAMS
    assert not [n for n in files if "soloist" in n.lower() or "key" in n.lower()]
    elves = {n for n, data in files.items() if data.startswith(b"\x7fELF")}
    assert elves == PROGRAMS
    assert sum(map(len, files.values())) < 4 << 20


def test_it_builds_for_the_player(tmp_path, monkeypatch):
    manifest, files, _ = bundled(tmp_path, monkeypatch, "arm")
    assert (manifest["arch"], manifest["sound"]) == ("armv7hf", True)
    assert PROGRAMS <= set(files)
    app = tmp_path / "app"
    for name in PROGRAMS:
        (app / name).parent.mkdir(parents=True, exist_ok=True)
        (app / name).write_bytes(files[name])
        (app / name).chmod(0o755)
        # A 32-bit ARM program.
        assert files[name][:5] == b"\x7fELF\x01" and files[name][18:20] == b"\x28\0"
    assert os.access(QEMU, os.X_OK), f"{QEMU} is missing"
    emulated = [str(QEMU), "-L", str(ROOTFS)]
    with launch(keyed(tmp_path / "home"), app, emulated) as sim:
        save_picture(sim, "arm-no-network", settled(sim))
        close(sim, "under qemu")
