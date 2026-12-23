"""SDL2's mogrix video driver: waiting for events.

Needs SDL2 built first: uv run mogrix y2 build sdl2 --target host
"""

from __future__ import annotations

import os
import signal
import time
from pathlib import Path

import pytest

from tests.y2.sdlrun import CLOSE, KEY, RELEASE, VISIBLE, WHEEL, finish, log, until

BACK = 2
SELECT = 1
BLUE = (0, 0, 255)
# Seconds within which a wait must end.
SOON = 0.05


def pid(host):
    return host._process.pid


def lines(host, start):
    return [line for line in log(host).splitlines() if line.startswith(start)]


def asleep(host):
    """Wait until the program says it is ready, and has had time to sleep."""
    until(host, "the program to be ready", lambda: "ready" in log(host).splitlines())
    time.sleep(0.3)
    return host


def wakeups(host):
    """The times that any thread of the program has gone to sleep."""
    total = 0
    for status in Path(f"/proc/{pid(host)}/task").glob("*/status"):
        for line in status.read_text().splitlines():
            if line.startswith("voluntary_ctxt_switches:"):
                total += int(line.split()[1])
    return total


def wakeups_a_second(host, seconds=3.0):
    before, began = wakeups(host), time.monotonic()
    time.sleep(seconds)
    return (wakeups(host) - before) / (time.monotonic() - began)


def busy(host, seconds=1.0):
    """The share of one processor that the program uses."""

    def used():
        fields = Path(f"/proc/{pid(host)}/stat").read_text().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")

    before = used()
    time.sleep(seconds)
    return (used() - before) / seconds


def came(host, what, count=1):
    """When the program got its `count`th such event."""
    until(host, what, lambda: len(lines(host, f"got {what} ")) >= count)
    return float(lines(host, f"got {what} ")[count - 1].split()[-1])


@pytest.mark.parametrize(
    "mode, hidden",
    [
        ("wait-event", False),
        ("wait-long", False),
        ("wait-event", True),
        ("wait-joystick", False),
    ],
    ids=["for-ever", "60-seconds", "hidden", "with-joysticks"],
)
def test_waiting_does_not_wake(player, mode, hidden):
    host = asleep(player(mode))
    if hidden:
        host.send(VISIBLE, b=0)
        came(host, "hidden")
        time.sleep(0.3)
    rate = wakeups_a_second(host)
    assert rate < 2, f"{rate:.0f} wakeups a second"


ENDINGS = {
    "wheel": (lambda host: host.send(WHEEL, b=1), "Down"),
    "key": (lambda host: host.send(KEY, BACK, 1), "Escape"),
    "close": (lambda host: host.send(CLOSE), "quit"),
    "visible": (lambda host: host.send(VISIBLE, b=0), "hidden"),
    "host-gone": (lambda host: host.disappear(), "quit"),
    "signal": (lambda host: os.kill(pid(host), signal.SIGTERM), "quit"),
}


@pytest.mark.parametrize("ending", ENDINGS)
@pytest.mark.parametrize("mode", ["wait-event", "wait-long"])
def test_an_event_ends_the_wait(player, mode, ending):
    host = asleep(player(mode))
    send, what = ENDINGS[ending]
    sent = time.monotonic()
    send(host)
    assert came(host, what) - sent < SOON


def test_a_short_timeout_is_kept(player):
    host = player("wait-short")
    until(host, "ten waits", lambda: len(lines(host, "waited")) == 10)
    waits = [line.split()[1:] for line in lines(host, "waited")]
    assert [got for got, _ in waits] == ["0"] * 10
    # SDL counts in whole milliseconds, and may round either way.
    assert all(98 <= float(ms) < 150 for _, ms in waits), waits


def eventfds(host):
    """The open flags of each eventfd that the program holds."""
    found = []
    for link in Path(f"/proc/{pid(host)}/fd").iterdir():
        if os.readlink(link) == "anon_inode:[eventfd]":
            info = Path(f"/proc/{pid(host)}/fdinfo/{link.name}").read_text()
            flags = next(x for x in info.splitlines() if x.startswith("flags:"))
            found.append(int(flags.split()[1], 8))
    return found


@pytest.mark.parametrize("mode", ["wait-thread", "wait-timer", "wait-reinit"])
def test_an_event_from_another_thread_ends_the_wait(player, mode):
    host = asleep(player(mode))
    until(host, "five events", lambda: len(lines(host, "latency")) == 5)
    latencies = [float(line.split()[1]) for line in lines(host, "latency")]
    assert max(latencies) < SOON * 1000, latencies
    if mode != "wait-timer":
        # Then pushes that come just as the program goes to sleep.
        until(host, "the race to end", lambda: "raced 3000" in log(host))
    # What woke the program is used up: it sleeps again.
    time.sleep(0.2)
    assert busy(host) < 0.2
    # One, however often the video system is started, that a child does not get
    # and that never blocks.
    (flags,) = eventfds(host)
    assert flags & os.O_CLOEXEC and flags & os.O_NONBLOCK, oct(flags)


@pytest.mark.parametrize(
    "mode, messages",
    [
        ("wait-drawn", [(KEY, BACK, 1)]),
        (
            "wait-left",
            [(KEY, SELECT, 1), (KEY, SELECT, 0)] * 2 + [(WHEEL, 0, 1)],
        ),
    ],
    ids=["a-key", "left-for-later"],
)
def test_a_message_read_while_drawing_is_not_slept_on(player, mode, messages):
    host = asleep(player(mode))
    for message in messages:
        host.send(*message)
    (host.home / "go").touch()
    assert float(finish(host).split("waited ")[1].split()[0]) < SOON * 1000


@pytest.mark.parametrize("mode", ["wait-event", "wait-long"])
def test_a_quit_that_is_due_again_comes(player, mode):
    host = asleep(player(mode))
    host.disappear()
    first = came(host, "quit")
    # Meanwhile it sleeps, though its socket stays readable.
    assert busy(host) < 0.2
    assert 1.9 < came(host, "quit", 2) - first < 2.5


def test_a_picture_that_had_to_wait_is_sent(player):
    host = asleep(player("wait-pending"))
    held = host.frames()
    assert len(held) == 2
    host.send(RELEASE, held[0])
    sent = time.monotonic()
    got = []
    while not got:
        assert time.monotonic() - sent < SOON, "no picture"
        time.sleep(0.001)
        got = host.frames()
    assert got == [held[0]]
    assert host.colour(got[0]) == BLUE
