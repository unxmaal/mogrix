"""The pretend player, against mogrix-testapp and small apps written here.

Build the test app first:
cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml
"""

from __future__ import annotations

import os
import signal
import struct
import subprocess
import sys
import textwrap
import threading
import time
import zlib
from pathlib import Path

import pytest

from mogrix.y2.hostsim import (
    BACK,
    NEXT,
    PLAY_PAUSE,
    PREVIOUS,
    SELECT,
    AppEnded,
    HostSim,
    ProtocolError,
)

REPO = Path(__file__).resolve().parents[2]
TESTAPP = REPO / "targets/y2/apphost/target/debug/mogrix-testapp"

BUFFER = 480 * 360 * 4
LIMIT = 10.0

# What every small app starts with.
PRELUDE = """
import fcntl, mmap, os, signal, socket, struct, sys, time

sock = socket.socket(fileno=int(os.environ["MOGRIX_HOST_FD"]))
memory = mmap.mmap(int(os.environ["MOGRIX_FB_FD"]), 1382400)

def send(kind, a=0, b=0):
    sock.send(struct.pack("<HHi", kind, a, b))

def receive():
    data = sock.recv(16)
    return struct.unpack("<HHi", data) if data else None

def wait_for(kind):
    while True:
        message = receive()
        if message is None:
            sys.exit(0)
        if message[0] == kind:
            return message

def draw(buffer, colour):
    start = buffer * 691200
    memory[start:start + 691200] = bytes(colour) * 172800
    send(2, buffer)

def hello():
    send(1, 1)
    wait_for(101)
"""


def testapp(mode):
    return [TESTAPP, mode]


def script(tmp_path, body):
    """An app of our own, in Python."""
    path = tmp_path / "app" / "bin" / "fake"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!{sys.executable} -I\n{PRELUDE}\n{textwrap.dedent(body)}")
    path.chmod(0o755)
    return [path]


def until(what, ready):
    end = time.monotonic() + LIMIT
    while True:
        value = ready()
        if value:
            return value
        assert time.monotonic() < end, f"timed out waiting for {what}"
        time.sleep(0.005)


def first_frame(sim):
    return until("the first frame", sim.latest_frame)


def is_dead(pid):
    try:
        stat = Path(f"/proc/{pid}/stat").read_text()
    except (FileNotFoundError, ProcessLookupError):
        return True
    return stat.rpartition(") ")[2][0] in "ZX"


def open_files():
    return sorted(os.listdir("/proc/self/fd"), key=int)


def pixel(frame, x=0, y=0):
    start = (y * 480 + x) * 4
    return tuple(frame[start : start + 4])


@pytest.fixture
def home(tmp_path):
    path = tmp_path / "home"
    path.mkdir()
    return path


def test_first_frame_arrives(home):
    with HostSim(testapp("good"), home) as sim:
        frame = first_frame(sim)
        assert len(frame) == BUFFER
        assert pixel(frame) == (0, 0, 128, 255)
        assert frame == bytes(pixel(frame)) * (480 * 360)
        assert sim.frames == 1


def test_wait_frame_returns_the_next_frame_with_alpha_255(tmp_path, home):
    app = script(
        tmp_path,
        """
        hello()
        number = 0
        while True:
            draw(number % 2, (number % 250, 7, 9, 0))
            number += 1
            wait_for(102)
        """,
    )
    with HostSim(app, home) as sim:
        first_frame(sim)
        before = sim.frames
        frame = sim.wait_frame()
        assert sim.frames > before
        assert len(frame) == BUFFER
        assert pixel(frame)[1:] == (7, 9, 255)


def test_wheel_changes_frame(home):
    with HostSim(testapp("good"), home) as sim:
        first = first_frame(sim)
        sim.wheel(1)
        until("a new picture", lambda: sim.latest_frame() != first)


def test_keys_visibility_and_tap_reach_the_app(home):
    assert (SELECT, BACK) == (1, 2)
    with HostSim(testapp("good"), home) as sim:
        sim.key(SELECT, True)
        sim.key(SELECT, False)
        started = time.monotonic()
        sim.tap(BACK)
        assert time.monotonic() - started >= 0.1
        sim.visible(False)
        sim.visible(False)
        sim.visible(True)
        sim.wheel(-3)
        assert sim.close() == 0
    messages = [
        line
        for line in (home / "messages").read_text().splitlines()
        if not line.startswith("RELEASE")
    ]
    assert messages == [
        "WELCOME 1",
        "KEY 1 1",
        "KEY 1 0",
        "KEY 2 1",
        "KEY 2 0",
        "VISIBLE 0",
        "VISIBLE 1",
        "WHEEL -3",
        "CLOSE",
    ]


def test_close_returns_exit_code_0(home):
    with HostSim(testapp("good"), home) as sim:
        first_frame(sim)
        assert sim.close() == 0
        assert sim.close() == 0
    assert (home / "counter").read_text() == "1"


def test_close_at_once_still_reaches_the_app(home):
    with HostSim(testapp("good"), home) as sim:
        assert sim.close() == 0
    assert (home / "counter").read_text() == "1"


def test_frames_are_still_released_during_close(tmp_path, home):
    app = script(
        tmp_path,
        """
        hello()
        wait_for(105)
        for number in range(5):
            draw(0, (number, 0, 0, 255))
            wait_for(102)
        sys.exit(4)
        """,
    )
    with HostSim(app, home) as sim:
        assert sim.close() == 4
        assert sim.frames == 5


def protocol_error(sim, match):
    with pytest.raises(ProtocolError, match=match):
        sim.wait_frame(LIMIT)
        sim.wait_frame(LIMIT)
    until("the app to be killed", lambda: is_dead(sim.pid))


@pytest.mark.parametrize(
    "mode, auto_release, match",
    [
        ("badmsg", True, "size"),
        ("badbuffer", True, "buffer 2"),
        ("badversion", True, "version 2"),
        # Held, so that the second FRAME cannot arrive after a RELEASE.
        ("reuse", False, "not released"),
    ],
)
def test_protocol_error_is_raised(home, mode, auto_release, match):
    with HostSim(testapp(mode), home, auto_release=auto_release) as sim:
        protocol_error(sim, match)
        with pytest.raises(ProtocolError, match=match):
            sim.wheel(1)


@pytest.mark.parametrize(
    "body, match",
    [
        ("send(2, 0)", "before WELCOME"),
        ("hello(); send(1, 1)", "second HELLO"),
        ("hello(); send(7)", "unknown type 7"),
        ("hello(); sock.send(bytes(9))", "size"),
        ("hello(); sock.send(b'')", "size"),
    ],
)
def test_other_broken_messages_are_protocol_errors(tmp_path, home, body, match):
    app = script(tmp_path, f"{body}\ntime.sleep(30)")
    with HostSim(app, home) as sim:
        protocol_error(sim, match)


def test_welcome_waits_for_hello(tmp_path, home):
    app = script(
        tmp_path,
        """
        import select
        print("output makes the host look at the app", flush=True)
        early = select.select([sock], [], [], 0.5)[0]
        hello()
        sys.exit(7 if early else 6)
        """,
    )
    with HostSim(app, home) as sim:
        with pytest.raises(AppEnded):
            sim.wait_frame(LIMIT)
        assert sim.returncode == 6


def test_no_hello_within_5_seconds_is_a_protocol_error(home, monkeypatch):
    assert HostSim.HELLO_LIMIT == 5.0
    monkeypatch.setattr(HostSim, "HELLO_LIMIT", 0.5)
    with HostSim(testapp("nohello"), home) as sim:
        protocol_error(sim, "HELLO")


def test_hanging_up_without_exiting_is_a_protocol_error(tmp_path, home):
    app = script(tmp_path, "hello(); sock.close(); time.sleep(30)")
    with HostSim(app, home) as sim:
        protocol_error(sim, "closed its socket")


def test_an_app_that_stops_reading_is_killed(home):
    with HostSim(testapp("freeze"), home) as sim:
        with pytest.raises(ProtocolError, match="stopped reading"):
            for _ in range(100_000):
                sim.wheel(1)
        until("the app to be killed", lambda: is_dead(sim.pid))


def test_an_unreported_protocol_error_is_raised_on_leaving(tmp_path, home):
    app = script(tmp_path, "hello(); send(7); time.sleep(30)")
    with pytest.raises(ProtocolError):
        with HostSim(app, home) as sim:
            until("the app to be killed", lambda: is_dead(sim.pid))


@pytest.mark.parametrize(
    "call",
    [
        lambda sim: sim.wait_frame(),
        lambda sim: sim.wait_stable(),
        lambda sim: sim.latest_frame(),
        lambda sim: sim.buffer(0),
        lambda sim: sim.wheel(1),
        lambda sim: sim.key(SELECT, True),
        lambda sim: sim.tap(SELECT),
        lambda sim: sim.visible(False),
        lambda sim: sim.release(0),
        lambda sim: sim.disconnect(),
    ],
)
def test_an_app_that_ended_raises_app_ended_with_its_log(tmp_path, home, call):
    app = script(tmp_path, "hello(); print('one'); print('boom'); sys.exit(3)")
    with HostSim(app, home) as sim:
        until("the app to exit", lambda: is_dead(sim.pid))
        with pytest.raises(AppEnded) as error:
            call(sim)
        assert error.value.returncode == 3
        assert "exit code 3" in str(error.value)
        assert "one\nboom" in str(error.value)
        with pytest.raises(AppEnded):
            sim.wheel(1)
        assert sim.close() == 3


def test_a_signal_gives_a_negative_exit_code(home):
    with HostSim(testapp("crash"), home) as sim:
        with pytest.raises(AppEnded) as error:
            sim.wait_frame(LIMIT)
        assert error.value.returncode == -signal.SIGABRT


def test_the_last_picture_can_be_saved_after_the_app_ended(tmp_path, home):
    app = script(tmp_path, "hello(); draw(0, (1, 2, 3, 0)); wait_for(102)")
    with HostSim(app, home) as sim:
        with pytest.raises(AppEnded):
            sim.wait_frame(LIMIT)
            sim.wait_frame(LIMIT)
        assert pixel(sim.latest_frame()) == (1, 2, 3, 255)
        assert pixel(sim.buffer(0)) == (1, 2, 3, 0)
        sim.save_png(tmp_path / "last.png")
    assert (tmp_path / "last.png").is_file()


def read_png(path):
    data = path.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    chunks, at = [], 8
    while at < len(data):
        (length,) = struct.unpack_from(">I", data, at)
        body = data[at + 4 : at + 8 + length]
        (crc,) = struct.unpack_from(">I", data, at + 8 + length)
        assert crc == zlib.crc32(body)
        chunks.append((body[:4], body[4:]))
        at += 12 + length
    assert [kind for kind, _ in chunks] == [b"IHDR", b"IDAT", b"IEND"]
    width, height, *rest = struct.unpack(">IIBBBBB", chunks[0][1])
    assert rest == [8, 6, 0, 0, 0]
    raw = zlib.decompress(chunks[1][1])
    stride = width * 4 + 1
    assert len(raw) == stride * height
    assert raw[::stride] == bytes(height), "every row is unfiltered"
    pixels = b"".join(raw[y * stride + 1 : (y + 1) * stride] for y in range(height))
    return width, height, pixels


def test_save_png(tmp_path, home):
    with HostSim(testapp("good"), home) as sim:
        frame = first_frame(sim)
        sim.save_png(tmp_path / "new" / "shot.png")
        other = bytearray(frame)
        other[(3 * 480 + 5) * 4 : (3 * 480 + 5) * 4 + 4] = bytes((9, 8, 7, 255))
        sim.save_png(tmp_path / "given.png", bytes(other))
    width, height, pixels = read_png(tmp_path / "new" / "shot.png")
    assert (width, height) == (480, 360)
    assert pixel(pixels, 479, 359) == (0, 0, 128, 255)
    assert pixel(read_png(tmp_path / "given.png")[2], 5, 3) == (9, 8, 7, 255)


def test_exit_kills_a_frozen_app(home):
    started = time.monotonic()
    with HostSim(testapp("freeze"), home) as sim:
        pid = sim.pid
        assert not is_dead(pid)
    assert is_dead(pid)
    assert time.monotonic() - started >= 2.0
    assert sim.close() == -signal.SIGKILL


def test_exit_kills_the_whole_group(home):
    with HostSim(testapp("fork"), home) as sim:
        path = home / "child"
        child = int(until("the child", lambda: path.exists() and path.read_text()))
        assert not is_dead(child)
    until("the child to die", lambda: is_dead(child))


def test_release_can_be_held_back(home):
    with HostSim(testapp("good"), home, auto_release=False) as sim:
        first = first_frame(sim)
        sim.wheel(1)
        until("the second frame", lambda: sim.frames == 2)
        second = sim.latest_frame()
        sim.wheel(1)
        with pytest.raises(TimeoutError):
            sim.wait_frame(0.5)
        assert sim.buffer(0) == first
        assert sim.buffer(1) == second
        sim.release(0)
        until("the third frame", lambda: sim.frames == 3)
        assert sim.buffer(0) == sim.latest_frame() != first
        assert sim.buffer(1) == second
        sim.release(1)
        with pytest.raises(ValueError):
            sim.release(1)
        with pytest.raises(ValueError):
            sim.release(2)


def test_disconnect_leaves_the_app_running(home):
    with HostSim(testapp("freeze"), home) as sim:
        sim.disconnect()
        sim.disconnect()
        time.sleep(0.3)
        assert not is_dead(sim.pid)
        with pytest.raises(RuntimeError, match="disconnected"):
            sim.wheel(1)


def test_close_after_disconnect_collects_an_app_that_quits(home):
    with HostSim(testapp("good"), home) as sim:
        first_frame(sim)
        sim.disconnect()
        assert sim.close() == 0


def report_of(home, **options):
    with HostSim(testapp("report"), home, **options) as sim:
        until("the app to exit", lambda: is_dead(sim.pid))
        pid = sim.pid
        assert sim.close() == 0, sim.log_path.read_text()
    lines = (home / "report").read_text().splitlines()
    values = {}
    for line in lines:
        key, _, value = line.partition(" ")
        values.setdefault(key, []).append(value)
    return pid, values


def test_app_starts_as_the_contract_says(home, monkeypatch):
    monkeypatch.setenv("NOT_FOR_THE_APP", "1")
    leaked = os.open("/dev/zero", os.O_RDONLY)
    os.dup2(leaked, 700, inheritable=True)
    try:
        pid, report = report_of(home)
    finally:
        os.close(leaked)
        os.close(700)
    app_dir = TESTAPP.parent.parent
    assert sorted(report["env"]) == sorted(
        [
            "MOGRIX_HOST_FD=3",
            "MOGRIX_FB_FD=4",
            f"MOGRIX_APP_DIR={app_dir}",
            f"HOME={home}",
            "PATH=/usr/bin:/bin",
            f"LD_LIBRARY_PATH={app_dir}/lib",
            "SDL_VIDEODRIVER=mogrix",
            "SDL_RENDER_DRIVER=software",
            "SDL_AUDIODRIVER=dummy",
        ]
    )
    files = dict(line.split(" ", 1) for line in report["fd"])
    assert sorted(files) == ["0", "1", "2", "3", "4"]
    assert files["0"] == "/dev/null"
    assert files["1"].startswith("pipe:") and files["2"] == files["1"]
    assert files["3"].startswith("socket:")
    assert "memfd:" in files["4"]
    assert report["pid"] == report["group"] == [str(pid)]
    assert str(os.getpgrp()) != str(pid)
    limits = sorted(report["limit"])
    assert "core 0 0" in limits
    ours = Path("/proc/self/limits").read_text().split("Max processes")[1].split()
    assert f"nproc {ours[0]} {ours[1]}" in limits
    assert report["NoNewPrivs"] == ["1"]


def test_an_app_may_open_256_files(home):
    _, report = report_of(home)
    assert "nofile 256 256" in report["limit"]


def test_the_app_starts_with_no_signal_ignored_or_blocked(home):
    # Not the test app: a Rust program ignores SIGPIPE by itself.
    with HostSim(["/bin/sh", "-c", "exec cat /proc/self/status"], home) as sim:
        until("the app to exit", lambda: is_dead(sim.pid))
        assert sim.close() == 0
    status = sim.log_path.read_text()
    assert "SigIgn:\t0000000000000000" in status
    assert "SigBlk:\t0000000000000000" in status


def test_env_adds_and_replaces_and_libraries_follow_the_app_dir(tmp_path, home):
    other = tmp_path / "other"
    _, report = report_of(home, env={"MOGRIX_APP_DIR": str(other), "EXTRA": "a b"})
    assert f"MOGRIX_APP_DIR={other}" in report["env"]
    assert f"LD_LIBRARY_PATH={other}/lib" in report["env"]
    assert "EXTRA=a b" in report["env"]
    _, report = report_of(home, env={"LD_LIBRARY_PATH": "/x", "PATH": "/y"})
    assert "LD_LIBRARY_PATH=/x" in report["env"]
    assert "PATH=/y" in report["env"]


def test_the_frame_memory_is_sealed(tmp_path, home):
    app = script(
        tmp_path,
        """
        fd = int(os.environ["MOGRIX_FB_FD"])
        print(os.fstat(fd).st_size, fcntl.fcntl(fd, fcntl.F_GET_SEALS))
        """,
    )
    with HostSim(app, home) as sim:
        until("the app to exit", lambda: is_dead(sim.pid))
        with pytest.raises(AppEnded):
            sim.wheel(1)
    # F_SEAL_SEAL | F_SEAL_SHRINK | F_SEAL_GROW
    assert sim.log_path.read_text().split() == ["1382400", "7"]


def test_the_log_stops_at_256_kib(tmp_path, home):
    app = script(
        tmp_path,
        """
        hello()
        for stream in (1, 2):
            for _ in range(1024):
                os.write(stream, b"x" * 1024)
        sys.exit(5)
        """,
    )
    (tmp_path / "victim").write_text("precious")
    (home / "app.log").symlink_to(tmp_path / "victim")
    with HostSim(app, home) as sim:
        with pytest.raises(AppEnded) as error:
            sim.wait_frame(LIMIT)
        assert error.value.returncode == 5
    assert sim.log_path == home / "app.log"
    assert sim.log_path.stat().st_size == 256 * 1024
    assert (tmp_path / "victim").read_text() == "precious"


def test_a_program_that_cannot_start_is_an_error(tmp_path, home):
    before = open_files(), threading.active_count()
    with pytest.raises(OSError, match="no/such/program"):
        HostSim(["/no/such/program"], home)
    assert (open_files(), threading.active_count()) == before


def test_wait_frame_times_out(home):
    with HostSim(testapp("good"), home) as sim:
        first_frame(sim)
        started = time.monotonic()
        # The one frame there is came before the call.
        with pytest.raises(TimeoutError):
            sim.wait_frame(0.3)
        assert time.monotonic() - started >= 0.3


def test_latest_frame_is_not_an_old_one(tmp_path, home):
    app = script(
        tmp_path,
        """
        hello()
        for number in range(1, 201):
            draw(number % 2, (number, 0, 0, 255))
            wait_for(102)
        time.sleep(30)
        """,
    )
    with HostSim(app, home) as sim:
        # Nobody reads them as they come.
        until("all the frames", lambda: sim.frames == 200)
        assert pixel(sim.latest_frame()) == (200, 0, 0, 255)


def test_latest_frame_is_none_before_the_first(home):
    with HostSim(testapp("freeze"), home) as sim:
        assert sim.latest_frame() is None
        with pytest.raises(RuntimeError, match="no frame"):
            sim.save_png(home / "none.png")


def test_wait_stable_returns_the_settled_picture(tmp_path, home):
    app = script(
        tmp_path,
        """
        hello()
        number = 0
        while True:
            draw(number % 2, (min(number, 8), 0, 0, 255))
            number += 1
            wait_for(102)
            time.sleep(0.05)
        """,
    )
    with HostSim(app, home) as sim:
        # Equal frames keep coming after the eighth.
        started = time.monotonic()
        frame = sim.wait_stable(quiet=1.0)
        assert pixel(frame) == (8, 0, 0, 255)
        assert time.monotonic() - started >= 1.0
        count = sim.frames
        until("more frames", lambda: sim.frames > count)


def test_wait_stable_works_when_no_more_frames_come(home):
    with HostSim(testapp("good"), home) as sim:
        first = sim.wait_stable(quiet=0.3)
        assert sim.frames == 1
        # None since the call: the quiet time still counts from the call.
        started = time.monotonic()
        assert sim.wait_stable(quiet=0.3) == first
        assert time.monotonic() - started >= 0.3


def test_wait_stable_times_out(home):
    with HostSim(testapp("freeze"), home) as sim:
        with pytest.raises(TimeoutError):
            sim.wait_stable(quiet=0.1, timeout=0.3)


def test_methods_work_from_any_thread(home):
    with HostSim(testapp("good"), home) as sim:
        first_frame(sim)
        errors = []

        def turn():
            try:
                for _ in range(20):
                    sim.wheel(1)
                    sim.latest_frame()
                    time.sleep(0.001)
            except BaseException as error:  # reported below
                errors.append(error)

        threads = [threading.Thread(target=turn) for _ in range(4)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(LIMIT)
        assert not errors
        assert sim.close() == 0


def test_five_minutes_without_input_closes_the_app(home, monkeypatch):
    assert HostSim.IDLE_LIMIT == 300.0
    monkeypatch.setattr(HostSim, "IDLE_LIMIT", 0.5)
    with HostSim(testapp("good"), home) as sim:
        with pytest.raises(AppEnded) as error:
            sim.wait_frame(LIMIT)
            sim.wait_frame(LIMIT)
        assert error.value.returncode == 0
    assert (home / "counter").read_text() == "1"


def test_no_descriptors_threads_or_processes_are_left(tmp_path):
    def state():
        return open_files(), threading.active_count()

    before = state()
    apps, pids = [], []
    for run in range(20):
        home = tmp_path / str(run)
        home.mkdir()
        try:
            with HostSim(testapp("fork" if run % 5 == 4 else "good"), home) as sim:
                apps.append(sim.pid)
                first = run % 5 != 4 and first_frame(sim)
                if run % 5 == 4:
                    child = home / "child"
                    until("the child", lambda: child.exists() and child.read_text())
                    pids.append(int(child.read_text()))
                    sim.disconnect()
                if run % 2:
                    raise KeyError("the test failed")
                assert first is not None
        except KeyError:
            pass
    assert state() == before
    for pid in apps + pids:
        until(f"{pid} to die", lambda: is_dead(pid))
    # Each app was reaped, so not even a zombie of it is left.
    assert not [pid for pid in apps if Path(f"/proc/{pid}").exists()]


def test_the_app_dies_with_the_process_that_uses_hostsim(tmp_path, home):
    helper = textwrap.dedent(
        """
        import sys, time
        from pathlib import Path
        sys.path.insert(0, sys.argv[1])
        from mogrix.y2.hostsim import HostSim

        with HostSim([sys.argv[2], "freeze"], sys.argv[3]) as sim:
            Path(sys.argv[4]).write_text(str(sim.pid))
            time.sleep(60)
        """
    )
    told = tmp_path / "pid"
    with subprocess.Popen(
        [sys.executable, "-c", helper, str(REPO), str(TESTAPP), str(home), str(told)],
        stderr=subprocess.PIPE,
    ) as process:
        try:
            def ready():
                assert process.poll() is None, process.stderr.read().decode()
                return told.exists() and told.read_text()

            pid = int(until("the helper to start the app", ready))
            time.sleep(0.2)
            assert not is_dead(pid)
        finally:
            process.kill()
    until("the app to die", lambda: is_dead(pid))


# The SD card. `reads` lets go of it and `keeps` does not; both write what they
# see to `card` in their home.


@pytest.fixture
def card(tmp_path):
    folder = tmp_path / "sd one"
    folder.mkdir()
    (folder / "take").write_text("sound")
    return folder


def seen(home, line):
    def look():
        path = home / "card"
        text = path.read_text() if path.exists() else ""
        return f"\n{line}\n" in f"\n{text}" and text

    return until(line, look)


@pytest.mark.parametrize("arguments", [{}, {"reads": False}, {"reads": None}])
def test_an_app_that_does_not_read_the_card_has_no_socket_for_it(home, arguments):
    _, report = report_of(home, **arguments)
    assert not [line for line in report["env"] if "MOGRIX_FILES" in line]
    assert len(report["fd"]) == 5


@pytest.mark.parametrize("sound, number", [(None, 5), (True, 6)])
def test_the_socket_for_the_card_is_as_on_the_player(home, card, sound, number):
    _, report = report_of(home, reads=True, card=card, sound=sound)
    assert f"MOGRIX_FILES_FD={number}" in report["env"]
    files = dict(line.split(" ", 1) for line in report["fd"])
    assert sorted(files) == [str(n) for n in range(number + 1)]
    assert files[str(number)].startswith("socket:")
    assert files[str(number)] != files["3"]


@pytest.mark.parametrize("sound, number", [(None, 5), (True, 6)])
def test_the_socket_for_the_card_comes_after_the_document(
    tmp_path, home, card, sound, number
):
    book = tmp_path / "a book.txt"
    book.write_text("a book")
    _, report = report_of(home, reads=True, card=card, sound=sound, document=book)
    assert f"MOGRIX_DOCUMENT_FD={number}" in report["env"]
    assert f"MOGRIX_FILES_FD={number + 1}" in report["env"]
    files = dict(line.split(" ", 1) for line in report["fd"])
    assert files[str(number)] == str(book)
    assert files[str(number + 1)].startswith("socket:")


def test_an_app_reads_the_card_and_lets_go(tmp_path, home, card):
    with HostSim(testapp("reads"), home, reads=True, card=card) as sim:
        text = seen(home, "held 1")
        assert text.splitlines()[1:] == ["file take 5 sound", "held 1"]
        first = text.splitlines()[0]
        assert first.startswith("card ") and "sd one" not in first
        sim.lend_card()
        seen(home, "card_going")
        time.sleep(2.5)
        first_frame(sim)  # it is still there
        other = tmp_path / "sd two"
        other.mkdir()
        sim.insert_card(other)
        text = seen(home, "held 0")
        assert text.splitlines()[-2] not in (first, "card none")
        # The same folder is the same card.
        sim.pull_card()
        seen(home, "card_gone")
        sim.insert_card(card)
        until("the first", lambda: (home / "card").read_text().count(first) == 2)
        assert sim.close() == 0


def test_an_app_that_keeps_the_card_is_closed(home, card):
    with HostSim(testapp("keeps"), home, reads=True, card=card) as sim:
        seen(home, "held 1")
        # A card that was pulled is nobody's to keep.
        sim.pull_card()
        time.sleep(2.5)
        first_frame(sim)
        sim.insert_card(card)
        until("the next", lambda: (home / "card").read_text().count("held 1") == 2)
        start = time.monotonic()
        sim.lend_card()
        with pytest.raises(AppEnded, match="files were on the SD card") as caught:
            sim.wait_frame(timeout=10)
        assert 1.9 < time.monotonic() - start < 4
        assert caught.value.returncode == 0


def test_a_card_that_was_not_used_can_go(home):
    with HostSim(testapp("keeps"), home, reads=True) as sim:
        seen(home, "card none")
        sim.lend_card()
        seen(home, "card_going")
        time.sleep(2.5)
        assert sim.close() == 0


def test_a_card_needs_an_app_that_reads_it(home, card, monkeypatch):
    with pytest.raises(ValueError, match="reads"):
        HostSim(testapp("good"), home, card=card)
    with pytest.raises(ValueError, match="not a folder"):
        HostSim(testapp("good"), home, reads=True, card=card / "take")
    with HostSim(testapp("good"), home) as sim:
        for call in (sim.lend_card, sim.pull_card, lambda: sim.insert_card(card)):
            with pytest.raises(RuntimeError, match="reads=True"):
                call()
    monkeypatch.setattr(HostSim, "CARD_HOST", card / "none")
    with pytest.raises(OSError, match="cargo build"):
        HostSim(testapp("good"), home, reads=True)


def test_the_card_leaves_nothing_behind(home, card):
    before = open_files(), threading.active_count()
    for end in ("close", "raise"):
        try:
            with HostSim(testapp("reads"), home, reads=True, card=card) as sim:
                seen(home, "held 1")
                helper = sim._card_host.pid
                if end == "raise":
                    raise KeyError("the test failed")
        except KeyError:
            pass
        assert not Path(f"/proc/{helper}").exists()
    assert (open_files(), threading.active_count()) == before


# Sound. A frame is 4 bytes, and a second 44100 frames.
SECOND = 44100 * 4

PLAYER = """
sound = int(os.environ.get("MOGRIX_SOUND_FD", "-1"))

def play(data):
    view = memoryview(data)
    while view:
        view = view[os.write(sound, view):]

def mark(name):
    open(os.path.join(os.environ["HOME"], name), "w").close()

def wait_for_press():
    while not wait_for(103)[2]:
        pass
"""


def player(tmp_path, body):
    return script(tmp_path, PLAYER + textwrap.dedent(body))


def marked(home, name):
    until(f"the app's {name}", (home / name).exists)


def pcm(sim):
    return b"".join(data for _, data in sim.played())


def played_bytes(sim, count):
    until(f"{count} bytes of sound", lambda: len(pcm(sim)) >= count)
    return pcm(sim)


@pytest.mark.parametrize("arguments", [{}, {"sound": False}], ids=["default", "false"])
def test_an_app_without_sound_gets_no_pipe(tmp_path, home, arguments):
    app = script(
        tmp_path,
        """
        hello()
        # 5 is free, or the copy of the frame memory that mmap made.
        five = os.path.exists("/proc/self/fd/5") and os.readlink("/proc/self/fd/5")
        print("MOGRIX_SOUND_FD" in os.environ, str(five).startswith("pipe:"))
        """,
    )
    with HostSim(app, home, **arguments) as sim:
        until("the app to exit", lambda: is_dead(sim.pid))
        assert sim.close() == 0
    assert sim.log_path.read_text().split() == ["False", "False"]


def test_the_pipe_is_as_on_the_player(tmp_path, home):
    app = player(
        tmp_path,
        """
        hello()
        print(os.environ["MOGRIX_SOUND_FD"], fcntl.fcntl(5, 1032))  # F_GETPIPE_SZ
        flags = fcntl.fcntl(5, fcntl.F_GETFL)
        print(flags & os.O_ACCMODE == os.O_WRONLY, bool(flags & os.O_NONBLOCK))
        print(sorted(int(n) for n in os.listdir("/proc/self/fd"))[:6], flush=True)
        # A child inherits it.
        os.system("printf 'abcd' >&5")
        start = time.monotonic()
        play(bytes(SECOND))
        print(time.monotonic() - start, flush=True)
        mark("written")
        time.sleep(30)
        """.replace("SECOND", str(SECOND)),
    )
    with HostSim(app, home, sound=True) as sim:
        marked(home, "written")
        data = played_bytes(sim, 4 + SECOND)
    lines = sim.log_path.read_text().splitlines()
    assert lines[0] == "5 16384"
    assert lines[1] == "True False"
    assert lines[2] == "[0, 1, 2, 3, 4, 5]"
    assert data == b"abcd" + bytes(SECOND)
    # A full pipe holds the writer until there is room. The pipe and what the
    # player reads ahead hold under 0.2 s.
    assert float(lines[3]) > 0.7


def ramp(seconds):
    """Frames that are all different, none of them silent."""
    return b"".join(struct.pack("<I", n + 1) for n in range(int(44100 * seconds)))


@pytest.mark.parametrize("starved", [False, True], ids=["free", "starved"])
def test_what_the_app_plays_can_be_read(tmp_path, home, starved):
    app = player(
        tmp_path,
        """
        import array
        data = array.array("I", range(1, 2 * 44100 + 1)).tobytes()
        hello()
        time.sleep(0.5)  # the player must not save this time up
        mark("start")
        play(data[:4001])
        time.sleep(0.02)
        play(data[4001:])
        time.sleep(30)
        """,
    )
    wanted = ramp(2)
    with HostSim(app, home, sound=True) as sim:
        marked(home, "start")
        began = time.monotonic()
        first = sim.wait_sound(since=0)
        while len(pcm(sim)) < len(wanted):
            assert time.monotonic() - began < LIMIT
            if starved:
                # The thread that reads gets to run only now and then.
                with sim._changed:
                    time.sleep(0.05)
            time.sleep(0.005)
        chunks = sim.played()
        assert pcm(sim) == wanted
        assert chunks[0] == first
        assert all(len(data) % 4 == 0 and data for _, data in chunks)
        times = [at for at, _ in chunks]
        assert times == sorted(times)
        # At the speed of playback, by the clock. Up to 0.1 s is read ahead.
        assert 1.8 < times[-1] - times[0] < 2.6
        # Nothing more is audible.
        with pytest.raises(TimeoutError):
            sim.wait_sound(0.3)


def keys_of(tmp_path, home, **arguments):
    app = script(
        tmp_path,
        """
        hello()
        while True:
            kind, a, b = receive()
            if kind == 105:
                break
            if kind in (103, 107):
                print(kind, a, b, flush=True)
        """,
    )
    with HostSim(app, home, **arguments) as sim:
        sim.quiet()
        for code in (PLAY_PAUSE, NEXT, PREVIOUS):
            sim.tap(code)
        sim.tap(SELECT)
        assert sim.close() == 0
    return sim.log_path.read_text().splitlines()


def test_play_keys_only_with_sound(tmp_path, home, monkeypatch):
    select = ["103 1 1", "103 1 0"]
    media = [f"103 {code} {down}" for code in (3, 4, 5) for down in (1, 0)]
    assert keys_of(tmp_path, home, sound=True) == ["107 0 0", *media, *select]
    assert keys_of(tmp_path, home, sound=False) == select
    # Without a word on sound, all is sent, as before there was any.
    assert keys_of(tmp_path, home) == ["107 0 0", *media, *select]
    # What is not sent is not input either.
    monkeypatch.setattr(HostSim, "IDLE_LIMIT", 0.5)
    with HostSim(testapp("good"), home, sound=False) as sim:
        with pytest.raises(AppEnded):
            for _ in range(20):
                sim.tap(PLAY_PAUSE)


def test_sound_after_quiet_is_dropped_until_a_key(tmp_path, home):
    app = player(
        tmp_path,
        """
        hello()
        play(b"\1" * 176400)
        mark("first")
        wait_for(107)
        play(b"\2" * 4096)
        mark("second")
        wait_for_press()
        play(b"\3" * 4096)
        wait_for(107)
        play(b"\4" * 40000)
        mark("fourth")
        wait_for(103)  # an up
        play(b"\\6" * 4096)
        mark("sixth")
        wait_for_press()
        play(b"\5" * 4096)
        time.sleep(30)
        """,
    )
    with HostSim(app, home, sound=True) as sim:
        sim.wait_sound(since=0)
        time.sleep(0.2)
        # Most of the first is still to be written: it is thrown away too.
        sim.quiet()
        marked(home, "second")
        sim.wheel(1)  # which is no KEY
        time.sleep(0.2)
        before = pcm(sim)
        assert 0 < len(before) < SECOND // 2 and set(before) == {1}
        sim.key(SELECT, True)
        played_bytes(sim, len(before) + 4096)
        assert pcm(sim) == before + b"\3" * 4096
        sim.quiet()
        marked(home, "fourth")
        time.sleep(0.1)
        sim.key(SELECT, False)  # an up is no new press
        marked(home, "sixth")
        time.sleep(0.1)
        assert pcm(sim) == before + b"\3" * 4096
        sim.tap(NEXT)
        played_bytes(sim, len(before) + 8192)
        assert pcm(sim) == before + b"\3" * 4096 + b"\5" * 4096


def test_what_waits_at_a_key_is_dropped(tmp_path, home):
    app = player(
        tmp_path,
        """
        hello()
        wait_for(107)
        play(b"\2" * 4096)
        mark("second")
        wait_for_press()
        play(b"\3" * 4096)
        time.sleep(30)
        """,
    )
    with HostSim(app, home, sound=True) as sim:
        sim.wheel(1)
        with sim._changed:
            sim.quiet()
            marked(home, "second")
            sim.key(SELECT, True)
        played_bytes(sim, 4096)
        time.sleep(0.1)
        assert pcm(sim) == b"\3" * 4096


def test_an_app_that_can_be_heard_is_not_idle(tmp_path, home, monkeypatch):
    assert (HostSim.SOUND_IDLE_LIMIT, HostSim.HEARD) == (1800.0, 30.0)
    monkeypatch.setattr(HostSim, "IDLE_LIMIT", 0.2)
    monkeypatch.setattr(HostSim, "SOUND_IDLE_LIMIT", 1.0)
    monkeypatch.setattr(HostSim, "HEARD", 0.5)

    def life(byte, seconds):
        app = player(
            tmp_path,
            f"""
            import threading
            def sing():
                play(b"\\{byte}" * {int(SECOND * seconds)})
            hello()
            threading.Thread(target=sing, daemon=True).start()
            wait_for(105)
            """,
        )
        started = time.monotonic()
        with HostSim(app, home, sound=True) as sim:
            with pytest.raises(AppEnded, match="closed after 1 s"):
                sim.wait_frame(LIMIT)
        return time.monotonic() - started

    # Silence is not heard: 1 s, and not the 0.2 s of an app without sound.
    assert 1.0 <= life(0, 2) < 2.5
    # 1.5 s of sound, 0.5 s in which it counts as heard, then the 1 s.
    assert life(1, 1.5) > 2.6


@pytest.mark.parametrize("end", ["close", "exit", "crash", "kill", "child", "nostart"])
def test_the_pipe_is_closed_at_the_end(tmp_path, home, end):
    body = {
        "close": "hello(); play(bytes(4096)); wait_for(105)",
        "exit": "hello(); play(bytes(4096))",
        "crash": "hello(); play(bytes(4096)); os.abort()",
        "kill": "hello(); play(bytes(400000)); time.sleep(30)",
        # A child that goes on writing, in the group and so killed with it.
        "child": "hello(); os.system('cat /dev/zero >&5 &'); wait_for(105)",
    }
    before = open_files(), threading.active_count()
    if end == "nostart":
        with pytest.raises(OSError, match="no/such/program"):
            HostSim(["/no/such/program"], home, sound=True)
    else:
        with HostSim(player(tmp_path, body[end]), home, sound=True) as sim:
            if end in ("exit", "crash"):
                until("the app to exit", lambda: is_dead(sim.pid))
            else:
                time.sleep(0.2)
            sim.close()
        # What was played can still be read.
        assert isinstance(sim.played(), list)
    assert (open_files(), threading.active_count()) == before


# An app that opens documents is handed one: an open file and its name.

HANDED = """
hello()
number = int(os.environ["MOGRIX_DOCUMENT_FD"])
flags = fcntl.fcntl(number, fcntl.F_GETFL)
print(number, os.environ["MOGRIX_DOCUMENT_NAME"])
print(flags & os.O_ACCMODE == os.O_RDONLY, os.lseek(number, 0, os.SEEK_CUR))
print(os.read(number, 100), os.pread(number, 3, 1))
links = {n: os.path.realpath(f"/proc/self/fd/{n}") for n in os.listdir("/proc/self/fd")}
print([n for n, path in links.items() if path.endswith(".txt")], flush=True)
"""


@pytest.mark.parametrize("sound, number", [(None, 5), (False, 5), (True, 6)])
def test_a_document_is_handed_over(tmp_path, home, sound, number):
    book = tmp_path / "Война и мир.txt"
    book.write_text("a book")
    before = open_files()
    with HostSim(script(tmp_path, HANDED), home, sound=sound, document=book) as sim:
        until("the app to exit", lambda: is_dead(sim.pid))
        sim.close()
    assert sim.log_path.read_text().splitlines() == [
        f"{number} Война и мир.txt",
        "True 0",
        "b'a book' b' bo'",
        str([str(number)]),
    ]
    assert open_files() == before


def test_without_a_document_nothing_is_said_of_one(tmp_path, home):
    app = script(
        tmp_path,
        """
        hello()
        print([name for name in os.environ if "DOCUMENT" in name], flush=True)
        """,
    )
    with HostSim(app, home) as sim:
        until("the app to exit", lambda: is_dead(sim.pid))
        sim.close()
    assert sim.log_path.read_text().splitlines() == ["[]"]


def test_a_document_that_is_not_there_is_an_error(tmp_path, home):
    before = open_files(), threading.active_count()
    with pytest.raises(OSError, match="no-such-book"):
        HostSim(script(tmp_path, "hello()"), home, document=tmp_path / "no-such-book")
    assert (open_files(), threading.active_count()) == before


# What is near. The test is the player: it reads and answers on `sim.near`.


@pytest.mark.parametrize("arguments", [{}, {"near": False}])
def test_an_app_that_does_not_look_around_has_no_socket_for_it(home, arguments):
    _, report = report_of(home, **arguments)
    assert not [line for line in report["env"] if "MOGRIX_NEAR" in line]
    assert len(report["fd"]) == 5


@pytest.mark.parametrize("sound, number", [(None, 6), (True, 7)])
def test_the_socket_for_what_is_near_is_the_last(home, card, sound, number):
    _, report = report_of(home, near=True, reads=True, card=card, sound=sound)
    assert f"MOGRIX_NEAR_FD={number}" in report["env"]
    files = dict(line.split(" ", 1) for line in report["fd"])
    assert sorted(files) == [str(n) for n in range(number + 1)]
    assert files[str(number)].startswith("socket:")
    assert files[str(number)] not in (files["3"], files[str(number - 1)])


def test_an_app_asks_what_is_near_and_is_told(home):
    before = open_files()
    with HostSim([*testapp("near"), '{"search":"wifi"}'], home, near=True) as sim:
        assert sim.near.recv(100) == b'{"search":"wifi"}'
        sim.near.send(b"told")
        until("the answer", lambda: (home / "near").read_text() == "told\n")
        assert sim.close() == 0
    assert open_files() == before
