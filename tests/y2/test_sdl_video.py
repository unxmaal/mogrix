"""SDL2's mogrix video driver: connecting to the player and drawing.

Needs SDL2 built first: uv run mogrix y2 build sdl2 --target host
"""

from __future__ import annotations

import os
import socket
import struct
import subprocess
import time

import pytest

from mogrix.y2.hostsim import HostSim

BUFFER = 480 * 360 * 4
LIMIT = 10.0

RED = (255, 0, 0)
GREEN = (0, 255, 0)
BLUE = (0, 0, 255)
BLACK = (0, 0, 0)
GREY = (10, 20, 30)


def pixel(frame, x, y):
    start = (y * 480 + x) * 4
    return tuple(frame[start : start + 3])


def colours(frame):
    """Every colour in a picture."""
    return {
        (r, g, b) for r, g, b in set(zip(frame[0::4], frame[1::4], frame[2::4]))
    }


def until(sim, what, ready):
    end = time.monotonic() + LIMIT
    while True:
        if ready():
            return
        assert time.monotonic() < end, f"timed out waiting for {what}: {log(sim)}"
        time.sleep(0.01)


def log(sim):
    return sim.log_path.read_text(errors="replace")


def finish(sim):
    """Wait for the program to end by itself and well. Returns what it printed."""
    until(sim, "the program to end", lambda: sim.returncode is not None)
    assert sim.close() == 0, log(sim)
    return log(sim)


@pytest.fixture
def start(sdlapp, sdl_env, tmp_path):
    running = []

    def start(mode, **arguments):
        sim = HostSim([sdlapp, mode], tmp_path / "home", env=sdl_env, **arguments)
        running.append(sim)
        return sim

    yield start
    for sim in running:
        sim.__exit__(None, None, None)


def test_display_is_480x360(start):
    output = finish(start("display")).splitlines()
    assert "driver mogrix" in output
    assert "displays 1 modes 1" in output
    assert "display 480x360 bits 32" in output
    assert "bytes per pixel 4" in output
    assert "fullscreen 480x360" in output
    assert "keyboard focus 1 mouse focus 1" in output
    assert "close on exec 1 1" in output


def assert_corners(frame):
    for x, y in ((0, 0), (39, 39)):
        assert pixel(frame, x, y) == RED
    for x, y in ((479, 0), (440, 39)):
        assert pixel(frame, x, y) == GREEN
    for x, y in ((0, 359), (39, 320)):
        assert pixel(frame, x, y) == BLUE
    for x, y in ((40, 0), (439, 0), (0, 40), (0, 319), (479, 359)):
        assert pixel(frame, x, y) == GREY


def test_window_pixels_reach_the_host(start):
    sim = start("corners")
    finish(sim)
    assert sim.frames == 1
    assert_corners(sim.latest_frame())


def test_software_renderer_works_when_accelerated_is_asked_for(start):
    sim = start("renderer")
    assert "renderer software" in finish(sim).splitlines()
    assert_corners(sim.latest_frame())


def test_a_smaller_window_is_at_the_top_left_and_the_rest_is_black(start):
    sim = start("small")
    assert "surface 200x100" in finish(sim).splitlines()
    frame = sim.latest_frame()
    assert pixel(frame, 0, 0) == RED
    assert pixel(frame, 199, 99) == GREEN
    assert pixel(frame, 100, 50) == GREY
    for x, y in ((200, 0), (200, 99), (0, 100), (479, 359)):
        assert pixel(frame, x, y) == BLACK


def test_a_larger_window_is_clipped(start):
    sim = start("large")
    assert "surface 640x480" in finish(sim).splitlines()
    frame = sim.latest_frame()
    assert pixel(frame, 0, 0) == RED
    assert pixel(frame, 479, 359) == GREY
    assert colours(frame) == {RED, GREY}
    # One frame was sent, so nothing may have been written to the other buffer.
    assert bytes(BUFFER) in (sim.buffer(0), sim.buffer(1))


def test_a_smaller_window_leaves_nothing_of_the_picture_before(start):
    # Held at first, so that both buffers have the red picture.
    sim = start("shrink", auto_release=False)
    until(sim, "both buffers", lambda: sim.frames == 2)
    assert colours(sim.buffer(0)) == colours(sim.buffer(1)) == {RED}
    sim.release(0)
    finish(sim)
    frame = sim.latest_frame()
    assert sim.frames == 3
    assert colours(frame) == {GREEN, BLACK}
    assert pixel(frame, 200, 0) == BLACK and pixel(frame, 0, 100) == BLACK


def test_an_update_of_some_rectangles_sends_the_whole_picture(start):
    # Both pictures are held, so the second is in the other buffer.
    sim = start("partial", auto_release=False)
    finish(sim)
    assert sim.frames == 2
    frame = sim.latest_frame()
    assert pixel(frame, 105, 105) == RED
    assert pixel(frame, 0, 0) == GREY
    assert pixel(frame, 479, 359) == GREY


def test_never_draws_into_an_unreleased_buffer(start):
    sim = start("animate", auto_release=False)

    def drawn():
        return log(sim).count("drew ")

    until(sim, "two frames", lambda: sim.frames == 2)
    held = [sim.buffer(0), sim.buffer(1)]
    assert held[0] != held[1]
    before = drawn()
    until(sim, "more drawing", lambda: drawn() >= before + 3)
    assert [sim.buffer(0), sim.buffer(1)] == held
    assert sim.frames == 2

    sim.release(0)
    until(sim, "a third frame", lambda: sim.frames == 3)
    assert sim.buffer(0) != held[0]
    assert sim.buffer(1) == held[1]


def test_a_dropped_frame_is_sent_later_if_drawing_stops(start):
    sim = start("stops", auto_release=False)
    until(sim, "the program to stop drawing", lambda: "stopped" in log(sim))
    assert sim.frames == 2
    sim.release(0)
    until(sim, "the last picture", lambda: sim.frames == 3)
    assert colours(sim.latest_frame()) == {BLUE}
    sim.release(1)
    finish(sim)
    assert sim.frames == 3


def test_video_can_be_quit_and_started_again(start):
    # The first frame stays held, so the program must remember that it is.
    sim = start("reinit", auto_release=False)
    assert finish(sim).splitlines().count("driver mogrix") == 2
    assert sim.frames == 2
    assert colours(sim.latest_frame()) == {GREEN}
    held = {frozenset(colours(sim.buffer(n))) for n in (0, 1)}
    assert held == {frozenset({RED}), frozenset({GREEN})}


def test_drawing_is_harmless_once_the_host_is_gone(start):
    sim = start("hostgone")
    until(sim, "the first picture", lambda: "presented" in log(sim))
    sim.disconnect()
    assert "still here" in finish(sim)


# Without HostSim, which always gives both descriptors.


@pytest.fixture
def run_directly(sdlapp, sdl_prefix):
    def run(descriptors, **variables):
        env = {
            "PATH": "/usr/bin:/bin",
            "LD_LIBRARY_PATH": str(sdl_prefix / "lib"),
            "SDL_VIDEODRIVER": "mogrix",
        } | variables
        return subprocess.run(
            [sdlapp, "corners"],
            env=env,
            pass_fds=descriptors,
            capture_output=True,
            text=True,
            timeout=20,
        )

    return run


@pytest.fixture
def connection():
    """The player's end and the app's end of the socket."""
    host, app = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    with host, app:
        yield host, app


@pytest.fixture
def memory():
    made = []

    def make(size=2 * BUFFER):
        number = os.memfd_create("test-fb")
        made.append(number)
        os.ftruncate(number, size)
        return number

    yield make
    for number in made:
        os.close(number)


def assert_not_offered(done):
    assert done.returncode == 1
    assert "mogrix not available" in done.stdout


def test_driver_not_offered_without_MOGRIX_HOST_FD(run_directly, memory):
    number = memory()
    assert_not_offered(run_directly([number], MOGRIX_FB_FD=str(number)))


@pytest.mark.parametrize("value", ["", "x", "-1", "3x", "999"])
def test_driver_not_offered_for_a_bad_number(run_directly, memory, value):
    number = memory()
    assert_not_offered(
        run_directly([number], MOGRIX_HOST_FD=value, MOGRIX_FB_FD=str(number))
    )


def test_driver_not_offered_for_memory_of_the_wrong_size(
    run_directly, connection, memory
):
    app = connection[1].fileno()
    number = memory(BUFFER)
    assert_not_offered(
        run_directly(
            [app, number], MOGRIX_HOST_FD=str(app), MOGRIX_FB_FD=str(number)
        )
    )


def test_no_welcome_is_an_error_after_5_seconds(run_directly, connection, memory):
    host, app = connection
    number = memory()
    began = time.monotonic()
    done = run_directly(
        [app.fileno(), number],
        MOGRIX_HOST_FD=str(app.fileno()),
        MOGRIX_FB_FD=str(number),
    )
    assert 4.5 < time.monotonic() - began < 10
    assert done.returncode == 1
    assert "WELCOME" in done.stdout
    assert struct.unpack("<HHi", host.recv(16)) == (1, 1, 0)
