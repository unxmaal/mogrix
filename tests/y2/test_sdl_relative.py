"""SDL2's mogrix video driver: the wheel and Select in relative mouse mode,
which is how a game is played.

Needs SDL2 built first: uv run mogrix y2 build sdl2 --target host
"""

from __future__ import annotations

import time

import pytest

from mogrix.y2.hostsim import BACK, SELECT
from tests.y2.sdlrun import finish, log, sign, until

LEFT = 1  # SDL_BUTTON_LEFT, and its bit in the buttons that are down
DEFAULT_PIXELS = 16
# The most clicks that one WHEEL message counts for.
WHEEL_LIMIT = 100
# The quarters of MOGRIX_WHEEL_PIXELS that the first clicks of a spin count
# for, and each one after them.
QUARTERS, FULL = (4, 4, 7, 10), 12
# Seconds that are clearly more than the 200 ms a click is remembered.
PAUSE = 0.25


def spun(clicks, pixels=DEFAULT_PIXELS):
    """What a spin of this many clicks, all at once, moves the mouse."""
    quarters = sum(QUARTERS[:clicks]) + FULL * max(clicks - len(QUARTERS), 0)
    return quarters * pixels // 4


def events(output):
    """The input events that the program printed, in order."""
    starts = ("keydown ", "keyup ", "textinput ", "motion ", "mouse")
    return [line for line in output.splitlines() if line.startswith(starts)]


def moves(output):
    """How far each motion went sideways."""
    return [int(line.split()[1]) for line in events(output) if line.startswith("motion ")]


def windows_of(output):
    """The ids of the windows that the program made."""
    return [
        int(line.split()[1])
        for line in output.splitlines()
        if line.startswith("window ")
    ]


def states(output):
    return [line for line in output.splitlines() if line.startswith("state ")]


def state(x, buttons=0, focus=1):
    return f"state moved {x} 0 buttons {buttons} focus {focus}"


def motion(x, window, buttons=0):
    return f"motion {x} 0 window {window} buttons {buttons}"


def mousedown(window, held=1):
    return f"mousedown {LEFT} window {window} held {held}"


def mouseup(window):
    return f"mouseup {LEFT} window {window} held 0"


def keys(name, window, *which):
    """The lines for Return, Down or Escape: `down` and `up`, as named."""
    code = {"Return": 13, "Down": 1073741905, "Escape": 27}[name]
    return [
        f"key{kind} {name} {code} repeat 0 window {window} held {int(kind == 'down')}"
        for kind in which
    ]


def tap(name, window):
    """Down and up in one PumpEvents: the key is never seen held."""
    down, up = keys(name, window, "down", "up")
    return [down.replace("held 1", "held 0"), up]


@pytest.fixture
def program(start):
    """Start the program in a mouse mode, once it is ready for signs."""

    def program(mode="mouse", pixels=None):
        env = {} if pixels is None else {"MOGRIX_WHEEL_PIXELS": pixels}
        sim = start(mode, env=env)
        until(sim, "the program to be ready", lambda: "ready" in log(sim).splitlines())
        return sim

    return program


def end(sim):
    """End the program. Returns what it printed and its first window's id."""
    sign(sim, "end")
    output = finish(sim)
    windows = windows_of(output)
    assert 0 not in windows
    return output, windows[0] if windows else 0


def select(sim, down):
    """Select goes down or up, and the program reads it."""
    sim.key(SELECT, down)
    sign(sim, "nothing")


def turn(sim, clicks):
    """Turn the wheel, and the program reads it."""
    sim.wheel(clicks)
    sign(sim, "nothing")


def test_wheel_moves_the_mouse_sideways(program):
    sim = program()
    sign(sim, "relative on")
    # The first 0 comes before SDL knows where the mouse is, when it would
    # post an event for no movement.
    for clicks in (0, 1, -1, 3, 0, -2):
        sim.wheel(clicks)
    sign(sim, "state")
    output, window = end(sim)
    # No clicks are no movement, and nothing is a key.
    assert events(output) == [motion(x, window) for x in (16, -16, spun(3), -32)]
    assert states(output) == [state(spun(3) - 32)]
    assert "relative 0 mode 1" in output.splitlines()


@pytest.mark.parametrize(
    "value, pixels",
    [
        (None, DEFAULT_PIXELS),
        ("1", 1),
        ("7", 7),
        ("480", 480),
        ("", DEFAULT_PIXELS),
        ("0", DEFAULT_PIXELS),
        ("-5", DEFAULT_PIXELS),
        ("481", DEFAULT_PIXELS),
        ("12px", DEFAULT_PIXELS),
        ("1.5", DEFAULT_PIXELS),
        (" 8", DEFAULT_PIXELS),
        ("4294967304", DEFAULT_PIXELS),  # 8, to a number that wraps
    ],
)
def test_pixels_per_click_from_MOGRIX_WHEEL_PIXELS(program, value, pixels):
    sim = program(pixels=value)
    sign(sim, "relative on")
    sim.wheel(2)
    output, window = end(sim)
    assert events(output) == [motion(2 * pixels, window)]


def test_the_pixels_are_read_once(program):
    sim = program()
    sign(sim, "change environment")
    sign(sim, "relative on")
    sim.wheel(1)
    output, window = end(sim)
    assert events(output) == [motion(DEFAULT_PIXELS, window)]


@pytest.mark.parametrize(
    "clicks, moved",
    [
        (WHEEL_LIMIT, spun(WHEEL_LIMIT, 480)),
        (WHEEL_LIMIT + 1, spun(WHEEL_LIMIT, 480)),
        (2**31 - 1, spun(WHEEL_LIMIT, 480)),
        (-(2**31), -spun(WHEEL_LIMIT, 480)),
    ],
)
def test_one_message_is_one_movement_however_large(program, clicks, moved):
    sim = program(pixels="480")
    sign(sim, "relative on")
    sim.wheel(clicks)
    sign(sim, "state")
    output, window = end(sim)
    assert events(output) == [motion(moved, window)]
    assert states(output) == [state(moved)]


def test_movement_is_reported_in_full_at_the_edge_of_the_window(program):
    sim = program(pixels="480")
    sign(sim, "relative on")
    # A window's width each, and slowly, so that each counts once.
    for _ in range(10):
        turn(sim, 1)
        time.sleep(PAUSE)
    sign(sim, "state")
    sim.wheel(-1)
    sign(sim, "state")
    output, window = end(sim)
    assert events(output) == [motion(480, window)] * 10 + [motion(-480, window)]
    assert states(output) == [state(10 * 480), state(-480)]


def test_select_is_the_left_button(program):
    sim = program()
    sign(sim, "relative on")
    select(sim, True)
    sign(sim, "state")
    select(sim, False)
    sign(sim, "state")
    sim.key(BACK, True)
    sim.key(BACK, False)
    output, window = end(sim)
    assert events(output) == [
        mousedown(window),
        mouseup(window),
        *tap("Escape", window),
    ]
    assert states(output) == [state(0, buttons=LEFT), state(0)]


def test_works_with_the_relative_warp_hint_on(program):
    sim = program()
    sign(sim, "game on")
    sim.wheel(2)
    sign(sim, "state")
    sim.wheel(-1)
    select(sim, True)
    select(sim, False)
    output, window = end(sim)
    assert events(output) == [
        motion(32, window),
        motion(-16, window),
        mousedown(window),
        mouseup(window),
    ]
    assert states(output) == [state(32)]


def test_changing_mode_while_select_is_down_releases_the_right_thing(program):
    sim = program()
    # Pressed in a menu, and let go in play.
    select(sim, True)
    sign(sim, "game on")
    select(sim, False)
    sign(sim, "state")
    # Pressed in play, and let go in a menu.
    select(sim, True)
    sign(sim, "game off")
    sign(sim, "state")
    select(sim, False)
    sign(sim, "state")
    # And each is let go of: the next press is what the mode says.
    select(sim, True)
    select(sim, False)
    sim.wheel(1)
    output, window = end(sim)
    assert events(output) == [
        *keys("Return", window, "down", "up"),
        mousedown(window),
        mouseup(window),
        *keys("Return", window, "down", "up"),
        *tap("Down", window),
    ]
    assert [line.split("buttons ")[1][0] for line in states(output)] == ["0", "1", "0"]


@pytest.mark.parametrize(
    "first, second",
    [
        ("relative on", "nothing"),
        ("relative on", "relative off"),
        ("nothing", "relative on"),
    ],
)
def test_a_second_down_is_ignored(program, first, second):
    sim = program()
    sign(sim, first)
    select(sim, True)
    sign(sim, second)
    select(sim, True)
    select(sim, False)
    output, window = end(sim)
    if first == "relative on":
        expected = [mousedown(window), mouseup(window)]
    else:
        expected = keys("Return", window, "down", "up")
    assert events(output) == expected


def test_a_change_of_mode_sends_nothing(program):
    sim = program()
    for command in ("relative on", "relative off", "game on", "game off"):
        sign(sim, command)
    sign(sim, "nothing")
    output, _ = end(sim)
    assert events(output) == []
    lines = [line for line in output.splitlines() if line.startswith("relative ")]
    assert lines == ["relative 0 mode 1", "relative 0 mode 0"] * 2


def test_a_quick_select_is_seen_down_once(program):
    """A game may look at the button only once a picture, and not at events."""
    sim = program()
    sign(sim, "relative on")
    for _ in range(2):
        sim.key(SELECT, True)
        sim.key(SELECT, False)
        sign(sim, "state")
        sign(sim, "state")
    # Also when the button was down before.
    select(sim, True)
    for down in (False, True, False):
        sim.key(SELECT, down)
    sign(sim, "state")
    sign(sim, "state")
    output, window = end(sim)
    quick = [mousedown(window), mouseup(window)]
    # The third is let go of and pressed again in one PumpEvents.
    let_go = mouseup(window).replace("held 0", "held 1")
    assert events(output) == [*quick * 2, mousedown(window), let_go, *quick]
    assert states(output) == [state(0, buttons=LEFT), state(0)] * 3


def test_a_release_after_the_wheel_is_not_late(program):
    sim = program()
    sign(sim, "relative on")
    select(sim, True)
    sim.wheel(1)
    sim.key(SELECT, False)
    sign(sim, "state")
    output, _ = end(sim)
    assert states(output) == [state(16)]


def test_a_lost_host_is_told_after_a_quick_select(program):
    sim = program()
    sign(sim, "relative on")
    sim.key(SELECT, True)
    sim.key(SELECT, False)
    sim.wheel(1)
    sim.disconnect()
    sign(sim, "nothing")
    assert "quit" not in log(sim).splitlines()
    sign(sim, "pumps")
    sign(sim, "end")
    output = finish(sim)
    (window,) = windows_of(output)
    seen = [line for line in output.splitlines() if line in ("quit", *events(output))]
    assert seen == [mousedown(window), mouseup(window), motion(16, window), "quit"]


def test_order_of_wheel_select_and_back_is_kept(program):
    sim = program()
    sign(sim, "relative on")
    sim.wheel(1)
    sim.key(SELECT, True)
    sim.wheel(-1)
    sim.key(SELECT, False)
    sim.wheel(2)
    sim.key(BACK, True)
    sim.key(BACK, False)
    sign(sim, "pumps")  # a quick Select takes more than one
    output, window = end(sim)
    assert events(output) == [
        motion(16, window),
        mousedown(window),
        motion(-16, window, buttons=LEFT),
        mouseup(window),
        motion(32, window),
        *tap("Escape", window),
    ]


def test_relative_mode_before_there_is_a_window(program):
    sim = program("mouse-without-window")
    sign(sim, "relative on")
    sim.wheel(1)
    select(sim, True)
    select(sim, False)
    sign(sim, "small window")
    sim.wheel(1)
    sign(sim, "state")
    sign(sim, "end")
    output = finish(sim)
    (window,) = windows_of(output)
    assert events(output) == [
        motion(16, 0),
        mousedown(0),
        mouseup(0),
        motion(16, window),
    ]
    assert states(output) == [state(32)]
    assert "relative 0 mode 1" in output.splitlines()


def test_the_mouse_stays_with_a_new_window(program):
    sim = program()
    sign(sim, "relative on")
    sign(sim, "hide cursor")
    # To the right edge of the large window, which is outside the small one.
    sim.wheel(40)
    sign(sim, "destroy window")
    time.sleep(PAUSE)  # or the next click would be part of that spin
    sim.wheel(1)
    sign(sim, "small window")
    select(sim, True)
    select(sim, False)
    sim.wheel(1)
    sign(sim, "state")
    sign(sim, "end")
    output = finish(sim)
    old, new = windows_of(output)
    assert events(output) == [
        motion(spun(40), old),
        motion(16, 0),
        mousedown(new),
        mouseup(new),
        motion(16, new),
    ]
    assert states(output) == [state(spun(40) + 32)]


@pytest.mark.parametrize("way", [1, -1])
def test_a_fast_spin_moves_farther(program, way):
    sim = program()
    sign(sim, "relative on")
    # A message each, close together, and then the same in one message.
    for _ in range(6):
        sim.wheel(way)
    sign(sim, "nothing")
    time.sleep(PAUSE)
    sim.wheel(6 * way)
    output, _ = end(sim)
    each = [16, 16, 28, 40, 48, 48]
    assert moves(output) == [way * x for x in (*each, spun(6))]


@pytest.mark.parametrize("way", [1, -1])
def test_a_fast_spin_loses_no_fraction_of_a_pixel(program, way):
    sim = program(pixels="1")
    sign(sim, "relative on")
    for _ in range(6):
        sim.wheel(way)
    output, _ = end(sim)
    # Quarters 4 4 7 10 12 12: the 3 quarters left by the third are used.
    assert moves(output) == [way * x for x in (1, 1, 1, 3, 3, 3)]


def test_slow_clicks_move_the_same_as_before(program):
    sim = program()
    sign(sim, "relative on")
    for clicks in (1, 1, 2, 1):
        turn(sim, clicks)
        time.sleep(PAUSE)
    # A steady turn with never more than two clicks in 200 ms.
    for _ in range(6):
        turn(sim, -1)
        time.sleep(0.13)
    output, _ = end(sim)
    assert moves(output) == [16, 16, 32, 16] + [-16] * 6


def test_turning_back_starts_slow_again(program):
    sim = program()
    sign(sim, "relative on")
    for clicks in (5, -1, -4, 1):
        sim.wheel(clicks)
    output, _ = end(sim)
    # The one that turns back is the first of the next spin.
    assert moves(output) == [spun(5), -16, 16 - spun(5), 16]


def test_turning_back_drops_the_fraction(program):
    sim = program(pixels="1")
    sign(sim, "relative on")
    sim.wheel(3)
    sim.wheel(-3)
    output, _ = end(sim)
    assert moves(output) == [spun(3, 1), -spun(3, 1)]


def leave_relative_mode(sim):
    sign(sim, "relative off")
    sign(sim, "relative on")


def hide(sim):
    sim.visible(False)
    sim.visible(True)
    sign(sim, "nothing")


def take_a_new_window(sim):
    sign(sim, "destroy window")
    sign(sim, "small window")


@pytest.mark.parametrize(
    "stop",
    [lambda sim: time.sleep(PAUSE), leave_relative_mode, hide, take_a_new_window],
    ids=["pause", "mode", "hidden", "window"],
)
def test_a_pause_starts_slow_again(program, stop):
    """And so does what ends play, however soon the wheel is turned after."""
    sim = program()
    sign(sim, "relative on")
    turn(sim, 5)
    stop(sim)
    turn(sim, 1)
    output, _ = end(sim)
    assert moves(output) == [spun(5), 16]


def test_the_wheel_in_a_menu_is_not_changed(program):
    sim = program()
    sim.wheel(6)
    sign(sim, "relative on")
    # The menu's clicks were no part of a spin.
    sim.wheel(2)
    sign(sim, "relative off")
    sim.wheel(6)
    output, window = end(sim)
    assert events(output) == [
        *tap("Down", window) * 6,
        motion(32, window),
        *tap("Down", window) * 6,
    ]
