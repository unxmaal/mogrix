"""SDL2's mogrix video driver: QUIET and the media buttons as SDL keys.

Needs SDL2 built first: uv run mogrix y2 build sdl2 --target host
"""

from __future__ import annotations

import time
from pathlib import Path

import pytest

from mogrix.y2.hostsim import BACK, NEXT, PLAY_PAUSE, PREVIOUS, SELECT
from tests.y2.sdlrun import KEY, VISIBLE, WHEEL, log, sign, until

QUIET = 107
# Seconds within which a wait must end.
SOON = 0.05
# What SDL calls the key of each media button.
NAMES = {PLAY_PAUSE: "AudioPlay", NEXT: "AudioNext", PREVIOUS: "AudioPrev"}


def events(host):
    """The keys, buttons and window events the program has printed, each as
    "keydown AudioStop", "mouseup 1" or "hidden"."""
    found = []
    for line in log(host).splitlines():
        words = line.split()
        if words and words[0] in ("keydown", "keyup", "mousedown", "mouseup"):
            found.append(" ".join(words[:2]))
        elif words and words[0] in ("hidden", "shown"):
            found.append(words[0])
    return found


def press(name):
    return [f"keydown {name}", f"keyup {name}"]


def ready(host):
    until(host, "the program to be ready", lambda: "ready" in log(host).splitlines())
    return host


def mouse(player):
    """A program that takes what has come at each sign, and a function that
    gives the events it has printed since it was ready: making its window
    gives one of its own."""
    host = ready(player("mouse"))
    sign(host, "nothing")
    start = len(events(host))
    return host, lambda: events(host)[start:]


def test_quiet_is_the_audio_stop_key(player):
    host, new = mouse(player)
    host.send(QUIET)
    sign(host, "nothing")
    assert new() == press("AudioStop"), "no key event comes"
    # In its place among the others: a quick Select in play is still held back
    # for one PumpEvents, and QUIET waits behind it.
    sign(host, "relative on")
    host.send(KEY, SELECT, 1)
    host.send(KEY, SELECT, 0)
    host.send(QUIET)
    before = len(new())
    sign(host, "nothing")
    assert new()[before:] == ["mousedown 1"]
    sign(host, "nothing")
    assert new()[before:] == ["mousedown 1", "mouseup 1", *press("AudioStop")]


def test_play_next_and_previous_are_media_keys(start):
    sim = ready(start("wait"))
    # Down and up as the host sends them, and in that order among themselves.
    sim.key(PLAY_PAUSE, True)
    sim.key(NEXT, True)
    sim.key(PLAY_PAUSE, False)
    sim.key(NEXT, False)
    sim.key(PREVIOUS, True)
    sim.key(PREVIOUS, False)
    sim.quiet()
    # What was sent before the CLOSE comes before the quit.
    assert sim.close() == 0, log(sim)
    assert [event for event in events(sim) if event.startswith("key")] == [
        "keydown AudioPlay",
        "keydown AudioNext",
        "keyup AudioPlay",
        "keyup AudioNext",
        *press("AudioPrev"),
        *press("AudioStop"),
    ], "no key event comes"


def test_they_arrive_while_hidden(player):
    host, new = mouse(player)
    host.send(VISIBLE, b=0)
    sign(host, "nothing")
    before = len(new())
    host.send(QUIET)
    for button in NAMES:
        host.send(KEY, button, 1)
        host.send(KEY, button, 0)
    host.send(VISIBLE, b=1)
    sign(host, "nothing")
    expected = press("AudioStop")
    for name in NAMES.values():
        expected += press(name)
    assert new()[before:] == [*expected, "shown"], "no key event comes"


def asleep(host):
    """Wait until the program sleeps in its poll."""
    wchan = Path(f"/proc/{host._process.pid}/wchan")
    until(host, "the program to sleep", lambda: "poll" in wchan.read_text())


MESSAGES = {
    "quiet": ((QUIET,), "AudioStop"),
    "play": ((KEY, PLAY_PAUSE, 1), "AudioPlay"),
    "next": ((KEY, NEXT, 1), "AudioNext"),
    "previous": ((KEY, PREVIOUS, 1), "AudioPrev"),
}


@pytest.mark.parametrize("hidden", [False, True], ids=["shown", "hidden"])
@pytest.mark.parametrize("message", MESSAGES)
@pytest.mark.parametrize("mode", ["wait-event", "wait-long"])
def test_they_end_a_wait(player, mode, message, hidden):
    host = ready(player(mode))
    asleep(host)
    if hidden:
        host.send(VISIBLE, b=0)
        until(host, "the hidden event", lambda: "got hidden " in log(host))
        asleep(host)
    send, name = MESSAGES[message]
    sent = time.monotonic()
    host.send(*send)
    start = f"got {name} "
    until(host, f"no key event comes: {name}", lambda: start in log(host))
    (line,) = [line for line in log(host).splitlines() if line.startswith(start)]
    assert float(line.split()[-1]) - sent < SOON


@pytest.mark.parametrize("button", NAMES, ids=NAMES.values())
def test_a_key_held_when_hidden_comes_up_once(player, button):
    host, new = mouse(player)
    name = NAMES[button]
    host.send(KEY, button, 1)
    host.send(KEY, button, 1)  # a second down is no second press
    host.send(VISIBLE, b=0)
    sign(host, "nothing")
    assert new() == [*press(name), "hidden"], "no key event comes"
    # The button's own up, if it still comes, gives nothing.
    host.send(VISIBLE, b=1)
    host.send(KEY, button, 0)
    sign(host, "nothing")
    assert new() == [*press(name), "hidden", "shown"]
    # And the next press is a press.
    host.send(KEY, button, 1)
    host.send(KEY, button, 0)
    sign(host, "nothing")
    assert new()[4:] == press(name)


def test_an_app_without_sound_sees_no_change(player):
    """A player that sends no QUIET and no media button gets what it got."""
    host, new = mouse(player)
    # Messages and buttons that mean nothing are still ignored.
    host.send(108)
    for button in (0, 6, 99):
        host.send(KEY, button, 1)
        host.send(KEY, button, 0)
    host.send(KEY, PLAY_PAUSE, 2)  # neither down nor up
    host.send(KEY, NEXT, 0)  # an up with no down
    host.send(KEY, BACK, 1)
    host.send(KEY, BACK, 0)
    host.send(WHEEL, b=1)
    host.send(VISIBLE, b=0)
    host.send(VISIBLE, b=1)
    sign(host, "nothing")
    assert new() == [*press("Escape"), *press("Down"), "hidden", "shown"]
