"""SDL2's mogrix video driver: the wheel and the buttons as keys, for menus.

Needs SDL2 built first: uv run mogrix y2 build sdl2 --target host
"""

from __future__ import annotations

import struct
import subprocess

import pytest

from mogrix.y2.hostsim import BACK, SELECT
from tests.y2.sdlrun import finish, log, until

# Message types of the host protocol.
WELCOME, KEY, WHEEL = 101, 103, 104

# SDL's keycodes, by the names of the scancodes.
KEYCODES = {"Down": 1073741905, "Up": 1073741906, "Return": 13, "Escape": 27}

# The most taps that one WHEEL message gives.
WHEEL_LIMIT = 100


def events(output):
    """The keyboard and text events that the program printed, in order."""
    return [
        line
        for line in output.splitlines()
        if line.startswith(("keydown ", "keyup ", "textinput "))
    ]


def window_of(output):
    """The id of the program's window."""
    (line,) = [line for line in output.splitlines() if line.startswith("window ")]
    number = int(line.split()[1])
    assert number != 0
    return number


def down(name, window, held=1):
    return f"keydown {name} {KEYCODES[name]} repeat 0 window {window} held {held}"


def up(name, window):
    return f"keyup {name} {KEYCODES[name]} repeat 0 window {window} held 0"


def tap(name, window):
    """A tap, whose two events arrive together: the key is never seen held."""
    return [down(name, window, held=0), up(name, window)]


def press(name, window):
    """A button that is still down while its event is read, and then up."""
    return [down(name, window), up(name, window)]


def ready(sim):
    until(sim, "the program to be ready", lambda: "ready" in log(sim).splitlines())


def select_down(sim):
    """Select down, and wait until the program has seen it."""
    sim.key(SELECT, True)
    until(sim, "Return to go down", lambda: "keydown Return" in log(sim))


def back(sim):
    """Back, short. The program ends at it."""
    sim.key(BACK, True)
    until(sim, "Escape to go down", lambda: "keydown Escape" in log(sim))
    sim.key(BACK, False)


def turned(start, *clicks):
    """Run the program, turn the wheel and end it. Returns what it printed."""
    sim = start("keys")
    ready(sim)
    for n in clicks:
        sim.wheel(n)
    back(sim)
    return finish(sim)


def test_wheel_clockwise_is_down_taps(start):
    output = turned(start, 3)
    window = window_of(output)
    assert events(output) == tap("Down", window) * 3 + press("Escape", window)


def test_wheel_back_is_up_taps(start):
    output = turned(start, -2)
    window = window_of(output)
    assert events(output) == tap("Up", window) * 2 + press("Escape", window)


def test_no_clicks_are_no_taps(start):
    output = turned(start, 0)
    assert events(output) == press("Escape", window_of(output))


@pytest.mark.parametrize(
    "clicks, name",
    [(WHEEL_LIMIT, "Down"), (2**31 - 1, "Down"), (-(2**31), "Up")],
)
def test_one_message_gives_a_limited_number_of_taps(start, clicks, name):
    output = turned(start, clicks)
    window = window_of(output)
    assert events(output) == tap(name, window) * WHEEL_LIMIT + press("Escape", window)


def test_select_is_return(start):
    sim = start("keys")
    ready(sim)
    select_down(sim)
    sim.key(SELECT, False)
    back(sim)
    output = finish(sim)
    window = window_of(output)
    # Exactly these, so Return is not text as well.
    assert events(output) == press("Return", window) + press("Escape", window)


def test_back_is_escape(start):
    sim = start("keys")
    ready(sim)
    back(sim)
    output = finish(sim)
    assert events(output) == press("Escape", window_of(output))


def test_a_second_down_is_not_a_second_press(start):
    sim = start("keys")
    ready(sim)
    select_down(sim)
    sim.key(SELECT, True)
    sim.key(SELECT, False)
    back(sim)
    output = finish(sim)
    window = window_of(output)
    assert events(output) == press("Return", window) + press("Escape", window)


def test_an_up_without_a_down_gives_nothing(start):
    sim = start("keys")
    ready(sim)
    sim.key(SELECT, False)
    back(sim)
    output = finish(sim)
    assert events(output) == press("Escape", window_of(output))


def test_events_without_a_window_have_window_0(start):
    sim = start("keys-without-window")
    ready(sim)
    sim.wheel(1)
    back(sim)
    assert events(finish(sim)) == tap("Down", 0) + press("Escape", 0)


def test_order_is_kept_for_what_is_read_while_waiting_for_a_release(start):
    sim = start("keys-after-waiting", auto_release=False)
    until(sim, "both buffers", lambda: "full" in log(sim) and sim.frames == 2)
    sim.wheel(1)
    sim.key(SELECT, True)
    sim.wheel(-1)
    sim.key(SELECT, False)
    sim.key(BACK, True)
    sim.key(BACK, False)
    (sim.home / "go").touch()
    output = finish(sim)
    window = window_of(output)
    # Everything arrives at once, so no key is seen held.
    assert events(output) == [
        *tap("Down", window),
        down("Return", window, held=0),
        *tap("Up", window),
        up("Return", window),
        *tap("Escape", window),
    ]


# The test is the player here, to send what HostSim will not.


@pytest.fixture
def play(sdlapp, sdl_prefix, connection, memory):
    """Run the program with WELCOME and these messages waiting for it."""
    host, app = connection

    def play(*messages):
        number = memory()
        for message in ((WELCOME, 1, 0), *messages):
            host.send(struct.pack("<HHi", *message))
        done = subprocess.run(
            [sdlapp, "keys"],
            env={
                "PATH": "/usr/bin:/bin",
                "LD_LIBRARY_PATH": str(sdl_prefix / "lib"),
                "SDL_VIDEODRIVER": "mogrix",
                "MOGRIX_HOST_FD": str(app.fileno()),
                "MOGRIX_FB_FD": str(number),
            },
            pass_fds=[app.fileno(), number],
            capture_output=True,
            text=True,
            timeout=20,
        )
        assert done.returncode == 0, done.stdout + done.stderr
        return done.stdout

    return play


def names(output):
    return [" ".join(line.split()[:2]) for line in events(output)]


ESCAPE = [(KEY, BACK, 1), (KEY, BACK, 0)]
ESCAPE_NAMES = ["keydown Escape", "keyup Escape"]


def test_order_is_kept_for_what_is_read_while_waiting_for_welcome(play):
    output = play(
        (WHEEL, 0, -1), (KEY, SELECT, 1), (WHEEL, 0, 1), (KEY, SELECT, 0), *ESCAPE
    )
    assert names(output) == [
        "keydown Up",
        "keyup Up",
        "keydown Return",
        "keydown Down",
        "keyup Down",
        "keyup Return",
        *ESCAPE_NAMES,
    ]


@pytest.mark.parametrize(
    "message",
    [(KEY, 0, 1), (KEY, 3, 1), (KEY, SELECT, 2), (KEY, SELECT, -1), (200, 1, 1)],
    ids=["key 0", "key 3", "flag 2", "flag -1", "unknown type"],
)
def test_a_wrong_message_is_ignored(play, message):
    # The wheel comes between, or a wrong Back would hide in the right one.
    output = play(message, (WHEEL, 0, 1), *ESCAPE)
    assert names(output) == ["keydown Down", "keyup Down", *ESCAPE_NAMES]


@pytest.mark.parametrize("flag", [2, -1])
def test_a_wrong_flag_does_not_let_go_of_a_button(play, flag):
    output = play(
        (KEY, SELECT, 1), (KEY, SELECT, flag), (WHEEL, 0, 1), (KEY, SELECT, 0), *ESCAPE
    )
    assert names(output) == [
        "keydown Return",
        "keydown Down",
        "keyup Down",
        "keyup Return",
        *ESCAPE_NAMES,
    ]
