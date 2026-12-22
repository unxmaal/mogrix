"""`mogrix y2 play`: an app in a browser, against mogrix-testapp.

Build the test app first:
cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml
"""

from __future__ import annotations

import http.client
import json
import os
import re
import select
import signal
import subprocess
import sys
import textwrap
import time
import zlib
from contextlib import contextmanager
from pathlib import Path

import pytest
from click.testing import CliRunner

from mogrix.y2 import play, recipe
from mogrix.y2.cmd_play import command
from mogrix.y2.hostsim import HostSim

REPO = Path(__file__).resolve().parents[2]
TESTAPP = REPO / "targets/y2/apphost/target/debug/mogrix-testapp"
LIMIT = 10.0
# The first colour of the `good` mode of mogrix-testapp.
BLUE = (0, 0, 128)

# An app of our own, in Python: draws a new picture whenever it may, or does
# what `body` says after HELLO.
PRELUDE = """
import json, mmap, os, socket, struct, sys, time

sock = socket.socket(fileno=int(os.environ["MOGRIX_HOST_FD"]))
memory = mmap.mmap(int(os.environ["MOGRIX_FB_FD"]), 1382400)

def send(kind, a=0, b=0):
    sock.send(struct.pack("<HHi", kind, a, b))

def wait_for(kind):
    while True:
        data = sock.recv(16)
        if not data:
            sys.exit(0)
        message = struct.unpack("<HHi", data)
        if message[0] == kind:
            return message

send(1, 1)
wait_for(101)
"""


def script(path, body):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!{sys.executable} -I\n{PRELUDE}\n{textwrap.dedent(body)}")
    path.chmod(0o755)
    return path


def until(what, ready):
    end = time.monotonic() + LIMIT
    while True:
        value = ready()
        if value:
            return value
        assert time.monotonic() < end, f"timed out waiting for {what}"
        time.sleep(0.01)


@contextmanager
def player(tmp_path, argv=None, **options):
    made = play.Player(
        argv or [TESTAPP, "good"], tmp_path / "home", port=0, **options
    )
    try:
        yield made
    finally:
        made.close()


def request(port, method, path, body=None, headers=None):
    """(status, headers, body) of one request."""
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=LIMIT)
    try:
        connection.request(method, path, body, headers or {})
        response = connection.getresponse()
        return response.status, dict(response.getheaders()), response.read()
    finally:
        connection.close()


def post(port, path, data=None, headers=None):
    return request(port, "POST", path, json.dumps(data or {}), headers)


def put(port, *events):
    status, _, body = post(port, "/input", {"events": list(events)})
    assert status == 200, body


def key(name, down):
    return {"type": "key", "key": name, "down": down}


def wheel(clicks):
    return {"type": "wheel", "clicks": clicks}


class Stream:
    """One open GET /stream, read part by part."""

    def __init__(self, port, query=""):
        self.connection = http.client.HTTPConnection("127.0.0.1", port, timeout=LIMIT)
        self.connection.request("GET", "/stream" + query)
        self.response = self.connection.getresponse()
        assert self.response.status == 200

    def part(self):
        """(headers, body) of the next part."""
        headers = {}
        while True:
            line = self.response.readline()
            assert line, "the stream ended"
            if line.startswith(b"--") or (line == b"\r\n" and not headers):
                continue
            if line == b"\r\n":
                break
            name, _, value = line.decode().partition(":")
            headers[name.lower()] = value.strip()
        return headers, self.response.read(int(headers["content-length"]))

    def picture(self):
        headers, body = self.part()
        assert headers["content-type"] == "image/png", body
        return int(headers["x-seq"]), body

    def end(self):
        """The message that says the app has ended, after any pictures."""
        while True:
            headers, body = self.part()
            if headers["content-type"] == "application/json":
                return json.loads(body)

    def quiet(self, seconds):
        """Whether nothing comes for that long. Only between two parts."""
        # A part ends with the next boundary, which is still to be read.
        for expected in (b"\r\n", b"--frame\r\n"):
            assert self.response.readline() == expected
        return not select.select([self.response.fp], [], [], seconds)[0]

    def close(self):
        self.response.close()
        self.connection.close()


def decode(png):
    """(width, height, top left pixel) of a PNG with no filters."""
    assert png.startswith(b"\x89PNG\r\n\x1a\n")
    at, data, header = 8, b"", None
    while at < len(png):
        size = int.from_bytes(png[at : at + 4], "big")
        kind, body = png[at + 4 : at + 8], png[at + 8 : at + 8 + size]
        if kind == b"IHDR":
            header = body
        elif kind == b"IDAT":
            data += body
        at += 12 + size
    width = int.from_bytes(header[:4], "big")
    height = int.from_bytes(header[4:8], "big")
    assert header[8] == 8 and header[9] == 2, "8 bits of RGB"
    rows = zlib.decompress(data)
    assert len(rows) == height * (1 + 3 * width)
    assert rows[0] == 0
    return width, height, tuple(rows[1:4])


def messages(tmp_path):
    """What the app was sent, but for RELEASE."""
    try:
        text = (tmp_path / "home" / "messages").read_text()
    except FileNotFoundError:
        return []
    return [line for line in text.splitlines() if not line.startswith("RELEASE")]


def test_page_loads(tmp_path):
    with player(tmp_path) as made:
        status, headers, body = request(made.port, "GET", "/")
        assert status == 200
        assert headers["Content-Type"].startswith("text/html")
        page = body.decode()
        for text in ("Enter", "Escape", "Close", "No sound", "diagonal", "pixelated"):
            assert text in page
        # Nothing from anywhere else.
        assert not re.search(r"(src|href)\s*=\s*[\"']?(https?:)?//", page)
        assert request(made.port, "GET", "/nothing")[0] == 404


def test_stream_sends_png_frames(tmp_path):
    with player(tmp_path) as made:
        first = Stream(made.port)
        seq, png = first.picture()
        assert decode(png) == (480, 360, BLUE)
        # One that comes late gets the newest picture at once.
        late = Stream(made.port)
        assert late.picture() == (seq, png)
        put(made.port, wheel(1))
        for stream in (first, late):
            later, changed = stream.picture()
            assert later > seq
            assert decode(changed)[2] != BLUE
        first.close()
        late.close()


def test_posted_wheel_and_keys_reach_the_app(tmp_path):
    with player(tmp_path) as made:
        put(made.port, key("select", True), key("select", True))
        put(made.port, key("select", False), key("select", False))
        put(made.port, wheel(-2), key("back", True), key("back", False))
        expected = [
            "WELCOME 1",
            "KEY 1 1",
            "KEY 1 0",
            "WHEEL -1",
            "WHEEL -1",
            "KEY 2 1",
            "KEY 2 0",
        ]
        until("the messages", lambda: len(messages(tmp_path)) >= len(expected))
        assert messages(tmp_path) == expected
        for bad in ({"events": [key("power", True)]}, {"events": 3}, {}):
            assert post(made.port, "/input", bad)[0] == 400


def test_wheel_clicks_are_paced_and_few(tmp_path):
    app = script(
        tmp_path / "app" / "bin" / "clicks",
        """
        while True:
            wait_for(104)
            print(time.monotonic(), flush=True)
        """,
    )
    with player(tmp_path, [app]) as made:
        log = tmp_path / "home" / "app.log"
        put(made.port, wheel(1000))
        time.sleep(0.5)
        times = [float(line) for line in log.read_text().split()]
        # Few are kept, and nothing is still being sent long after.
        assert 1 <= len(times) <= 4
        for _ in range(20):
            put(made.port, wheel(1))
        time.sleep(0.5)
        times = [float(line) for line in log.read_text().split()]
        gaps = [late - early for early, late in zip(times, times[1:])]
        assert len(times) >= 5
        assert min(gaps) >= 0.025, gaps


def test_turning_back_drops_the_clicks_that_wait(tmp_path):
    with player(tmp_path) as made:
        put(made.port, wheel(3), wheel(-1), key("select", True))
        until("the key", lambda: "KEY 1 1" in messages(tmp_path))
        assert messages(tmp_path) == ["WELCOME 1", "WHEEL -1", "KEY 1 1"]


def test_held_back_closes_and_sends_no_key(tmp_path):
    with player(tmp_path) as made:
        stream = Stream(made.port)
        stream.picture()
        put(made.port, key("back", True))
        assert stream.end()["code"] == 0
        assert messages(tmp_path) == ["WELCOME 1", "CLOSE"]


def test_close_button_ends_with_code_and_log(tmp_path):
    app = script(
        tmp_path / "app" / "bin" / "closer",
        """
        print("the last words", flush=True)
        wait_for(105)
        """,
    )
    with player(tmp_path, [app]) as made:
        stream = Stream(made.port)
        until("the log", lambda: (tmp_path / "home" / "app.log").read_text())
        assert post(made.port, "/close")[0] == 200
        ended = stream.end()
        assert ended["code"] == 0
        assert "exit code 0" in ended["message"]
        assert "the last words" in ended["message"]
        assert made.wait(LIMIT)
        assert made.returncode == 0


def test_crash_says_exit_code_and_log(tmp_path):
    app = script(
        tmp_path / "app" / "bin" / "crasher",
        """
        time.sleep(0.5)
        print("something broke", flush=True)
        sys.exit(3)
        """,
    )
    with player(tmp_path, [app]) as made:
        ended = Stream(made.port).end()
        assert ended["code"] == 3
        assert "exit code 3" in ended["message"]
        assert "something broke" in ended["message"]


def test_idle_app_is_closed_and_the_page_is_told(tmp_path, monkeypatch):
    assert HostSim.IDLE_LIMIT == 300
    monkeypatch.setattr(HostSim, "IDLE_LIMIT", 1.0)
    with player(tmp_path) as made:
        ended = Stream(made.port).end()
        assert ended["code"] == 0
        assert "without input" in ended["message"]


def test_a_stalled_browser_skips_to_the_newest(tmp_path):
    with player(tmp_path) as made:
        stalled = Stream(made.port, "?client=slow")
        seen = [stalled.picture()[0]]
        for _ in range(10):
            put(made.port, wheel(1))
            time.sleep(0.05)
        # Only a few are sent to one that does not say it has drawn them.
        seen += [stalled.picture()[0], stalled.picture()[0]]
        assert stalled.quiet(0.3)
        newest = Stream(made.port).picture()[0]
        assert newest > seen[-1] + 1
        post(made.port, "/seen", {"client": "slow", "seq": seen[-1]})
        assert stalled.picture()[0] == newest
        stalled.close()


def test_at_least_30_pictures_a_second(tmp_path):
    app = script(
        tmp_path / "app" / "bin" / "busy",
        """
        number = 0
        while True:
            start = (number % 2) * 691200
            row = b"".join(bytes((number % 251, x % 256, 40, 255)) for x in range(480))
            memory[start:start + 691200] = row * 360
            send(2, number % 2)
            number += 1
            wait_for(102)
        """,
    )
    with player(tmp_path, [app]) as made:
        stream = Stream(made.port, "?client=fast")
        stream.picture()
        count, start = 0, time.monotonic()
        while time.monotonic() - start < 1.0:
            seq, _ = stream.picture()
            post(made.port, "/seen", {"client": "fast", "seq": seq})
            count += 1
        assert count / (time.monotonic() - start) >= 30
        stream.close()


def test_listens_on_localhost_by_default(tmp_path):
    defaults = {option.name: option.default for option in command.params}
    assert (defaults["host"], defaults["port"]) == ("127.0.0.1", 8480)
    with player(tmp_path) as made:
        assert made.address == "127.0.0.1"
        assert made.url == f"http://127.0.0.1:{made.port}/"


def test_refuses_a_foreign_host_header(tmp_path):
    with player(tmp_path) as made:
        for name in ("localhost", "127.0.0.1"):
            headers = {"Host": f"{name}:{made.port}"}
            assert request(made.port, "GET", "/", headers=headers)[0] == 200
        foreign = {"Host": f"evil.example:{made.port}"}
        for method, path in (("GET", "/"), ("GET", "/stream"), ("POST", "/close")):
            assert request(made.port, method, path, headers=foreign)[0] == 403
        assert not made.wait(0.2)


def test_refuses_a_post_from_another_site(tmp_path):
    with player(tmp_path) as made:
        for origin in ("http://evil.example", "null", "http://localhost:1"):
            status = post(made.port, "/close", headers={"Origin": origin})[0]
            assert status == 403, origin
        assert not made.wait(0.2)
        own = {"Origin": f"http://127.0.0.1:{made.port}"}
        assert post(made.port, "/input", {"events": []}, own)[0] == 200


@contextmanager
def running(tmp_path, *args):
    """The real command. Gives (process, its first lines, port)."""
    env = os.environ | {"Y2_PREFIX": str(tmp_path / "prefix"), "PYTHONUNBUFFERED": "1"}
    process = subprocess.Popen(
        [sys.executable, "-c", "from mogrix.cli import main; main()", "y2", "play",
         *map(str, args)],
        cwd=REPO,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )
    try:
        output = b""
        end = time.monotonic() + LIMIT
        while not re.search(rb"ssh -L [^\n]*\n", output):
            left = end - time.monotonic()
            assert left > 0, output.decode()
            if select.select([process.stdout], [], [], left)[0]:
                more = os.read(process.stdout.fileno(), 4096)
                assert more, output.decode()
                output += more
        text = output.decode()
        port = int(re.search(r"http://[0-9.]+:(\d+)/", text).group(1))
        yield process, text, port
    finally:
        if process.poll() is None:
            process.kill()
        process.wait()
        process.stdout.close()


def children(pid):
    """The processes that any thread of `pid` started."""
    found = []
    for task in Path(f"/proc/{pid}/task").iterdir():
        found += (task / "children").read_text().split()
    return [int(child) for child in found]


def is_dead(pid):
    try:
        stat = Path(f"/proc/{pid}/stat").read_text()
    except (FileNotFoundError, ProcessLookupError):
        return True
    return stat.rpartition(") ")[2][0] in "ZX"


@pytest.mark.parametrize("number", [signal.SIGINT, signal.SIGTERM])
def test_stops_the_app_on_exit(tmp_path, number):
    with running(tmp_path, "--port", "0", TESTAPP, "good") as (process, text, port):
        assert f"ssh -L {port}:127.0.0.1:{port} " in text
        assert "WARNING" not in text
        stream = Stream(port)
        stream.picture()
        (app,) = children(process.pid)
        start = time.monotonic()
        process.send_signal(number)
        assert process.wait(3) == 0
        assert time.monotonic() - start < 3
        assert is_dead(app)
    home = tmp_path / "prefix" / "play" / "mogrix-testapp"
    assert (home / "counter").read_text() == "1", "the app was asked to close"


def test_closing_the_app_ends_the_command(tmp_path):
    with running(tmp_path, "--port", "0", TESTAPP, "good") as (process, _, port):
        assert post(port, "/close")[0] == 200
        assert process.wait(3) == 0


def test_other_host_prints_a_warning(tmp_path):
    args = ("--port", "0", "--host", "127.0.0.2", TESTAPP, "good")
    with running(tmp_path, *args) as (_, text, _port):
        assert "WARNING" in text
        assert "can control the app" in text


def test_arguments_after_the_program_belong_to_it(tmp_path):
    app = script(
        tmp_path / "app" / "bin" / "echo",
        """
        print(json.dumps(sys.argv[1:]), flush=True)
        wait_for(105)
        """,
    )
    args = ["--port", "1", "--help", "--", "-x"]
    with running(tmp_path, "--port", "0", app, *args) as (_, _text, _port):
        log = tmp_path / "prefix" / "play" / "echo" / "app.log"
        until("the log", lambda: log.is_file() and log.read_text().endswith("\n"))
        assert json.loads(log.read_text()) == args


def fake_recipe(targets, name, app=True):
    folder = targets / name
    folder.mkdir(parents=True)
    text = (
        f"name: {name}\nversion: '1'\nsource: https://example.invalid/a.tar.gz\n"
        f"sha256: '{'0' * 64}'\nsteps: ['true']\nlicenses: [COPYING]\n"
    )
    if app:
        text += f"app: {{id: {name}, name: Fake, exec: bin/{name}}}\n"
    (folder / "recipe.yaml").write_text(text)


@pytest.mark.parametrize(
    "name, why",
    [("unknown", "unknown recipe"), ("unbuilt", "is not built"), ("library", "no `app`")],
)
def test_recipe_errors_name_the_build_command(tmp_path, monkeypatch, name, why):
    monkeypatch.setattr(recipe, "TARGETS", tmp_path / "targets")
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / "prefix"))
    fake_recipe(tmp_path / "targets", "unbuilt")
    fake_recipe(tmp_path / "targets", "library", app=False)
    result = CliRunner().invoke(command, ["--port", "0", name])
    assert result.exit_code == 1, result.output
    assert len(result.output.strip().splitlines()) == 1, result.output
    assert why in result.output
    assert f"uv run mogrix y2 build {name} --target host" in result.output


def test_runs_a_built_recipe_from_the_prefix(tmp_path, monkeypatch):
    monkeypatch.setattr(recipe, "TARGETS", tmp_path / "targets")
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / "prefix"))
    fake_recipe(tmp_path / "targets", "fake")
    prefix = tmp_path / "prefix" / "host"
    program = script(prefix / "bin" / "fake", "wait_for(105)")
    argv, env, home = play.resolve("fake")
    assert argv == [str(program)]
    assert env == {"MOGRIX_APP_DIR": str(prefix)}
    assert home == tmp_path / "prefix" / "play" / "fake"


def test_home_is_in_the_work_folder_without_y2_prefix(monkeypatch):
    monkeypatch.delenv("Y2_PREFIX", raising=False)
    argv, env, home = play.resolve(str(TESTAPP))
    assert argv == [str(TESTAPP)]
    assert env == {}
    assert home == recipe.WORK / "play" / "mogrix-testapp"
