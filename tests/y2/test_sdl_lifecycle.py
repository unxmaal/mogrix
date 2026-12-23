"""SDL2's mogrix video driver: being closed and hidden, and losing the host.

Needs SDL2 built first: uv run mogrix y2 build sdl2 --target host
"""

from __future__ import annotations

import time

import pytest

from mogrix.y2.hostsim import BACK, SELECT
from tests.y2.sdlrun import CLOSE, KEY, RELEASE, VISIBLE, finish, log, sign, until

RED = (255, 0, 0)
GREEN = (0, 255, 0)
BLUE = (0, 0, 255)


def lines(sim, *starts):
    return [line for line in log(sim).splitlines() if line.startswith(starts)]


def ready(sim):
    until(sim, "the program to be ready", lambda: "ready" in log(sim).splitlines())
    return sim


def quits(sim):
    return log(sim).splitlines().count("quit")


def draw_more(sim, count):
    before = log(sim).count("drew ")
    until(
        sim, f"{count} more pictures", lambda: log(sim).count("drew ") >= before + count
    )


# Close


def test_close_is_a_quit_event(start):
    sim = ready(start("wait"))
    sim.key(BACK, True)
    # A program that does not end is killed after 2 seconds, with another code.
    assert sim.close() == 0, log(sim)
    # What was sent before comes first.
    got = lines(sim, "keydown", "quit", "time")
    assert [line.split()[0] for line in got] == ["keydown", "quit"]


def test_a_close_then_the_end_of_file_is_one_quit_event(player):
    host = ready(player("mouse"))
    host.send(CLOSE)
    host.disappear()
    sign(host, "pumps")
    assert quits(host) == 1


def test_a_close_not_yet_handled_outlives_the_video_system(player):
    host = ready(player("reinit-unhandled"))
    host.send(CLOSE)
    (host.home / "go").touch()
    assert finish(host).splitlines().count("quit") == 1


# The end of the host


def test_host_disappearing_is_a_quit_event(start):
    sim = ready(start("wait"))
    sim.disconnect()
    assert finish(sim).splitlines().count("quit") == 1


def test_the_quit_event_comes_again_while_the_host_is_gone(player):
    # For a program that threw the first one away with its other events.
    host = ready(player("mouse"))
    host.disappear()
    sign(host, "pumps")
    assert quits(host) == 1
    began = time.monotonic()
    sign(host, "await quit")
    assert quits(host) == 2
    # Slowly: not at every PumpEvents.
    assert time.monotonic() - began > 1


def test_host_disappearing_while_drawing_does_not_kill_the_program(player):
    host = ready(player("mouse"))
    host.stop_reading()
    # The program's next send fails, and it has seen no end of file.
    sign(host, "draw red")
    sign(host, "nothing")  # takes what the failure gave
    assert quits(host) == 1
    sign(host, "end")
    finish(host)


# Hidden


def test_no_frames_while_hidden(start):
    sim = ready(start("redraw"))
    until(sim, "frames", lambda: sim.frames >= 3)
    sim.visible(False)
    until(sim, "the hidden event", lambda: lines(sim, "hidden"))
    draw_more(sim, 1)
    frames = sim.frames
    draw_more(sim, 5)
    assert sim.frames == frames
    sim.visible(True)
    until(sim, "frames again", lambda: sim.frames >= frames + 3)


def test_hidden_and_shown_window_events(player):
    host = ready(player("mouse"))
    sign(host, "small window")
    sign(host, "nothing")  # prints what making the window gave
    before = len(lines(host, "hidden", "shown"))
    host.send(VISIBLE, b=0)
    host.send(VISIBLE, b=0)
    sign(host, "nothing")
    host.send(VISIBLE, b=1)
    host.send(VISIBLE, b=1)
    sign(host, "nothing")
    ids = [int(line.split()[1]) for line in lines(host, "window ")]
    assert len(set(ids)) == 2
    events = lines(host, "hidden", "shown")[before:]
    assert sorted(events[:2]) == sorted(f"hidden window {number}" for number in ids)
    assert sorted(events[2:]) == sorted(f"shown window {number}" for number in ids)
    # Nothing was ever drawn, so there is nothing to send again.
    assert host.frames() == []


@pytest.mark.parametrize(
    "mode, button, down, up",
    [
        (None, SELECT, "keydown Return", "keyup Return"),
        ("relative on", SELECT, "mousedown 1", "mouseup 1"),
        (None, BACK, "keydown Escape", "keyup Escape"),
    ],
    ids=["select-in-a-menu", "select-in-relative-mode", "back"],
)
def test_hiding_lets_go_of_held_buttons(player, mode, button, down, up):
    host = ready(player("mouse"))
    if mode:
        sign(host, mode)

    def events():
        return lines(host, "keydown", "keyup", "mousedown", "mouseup", "hidden")

    host.send(KEY, button, 1)
    host.send(VISIBLE, b=0)
    sign(host, "nothing")
    got = events()
    assert len(got) == 3, got
    assert got[0].startswith(down) and got[1].startswith(up), got
    assert got[2].startswith("hidden")
    # The button's own up, if it still comes, gives nothing.
    host.send(VISIBLE, b=1)
    host.send(KEY, button, 0)
    sign(host, "nothing")
    assert len(events()) == 3
    # And the next press is a press.
    host.send(KEY, button, 1)
    host.send(KEY, button, 0)
    sign(host, "pumps")  # a quick Select in play takes more than one
    got = events()[3:]
    assert len(got) == 2
    assert got[0].startswith(down) and got[1].startswith(up)


def test_fullscreen_window_stays_480x360_when_hidden(player):
    host = ready(player("mouse"))
    sign(host, "fullscreen window")
    sign(host, "nothing")  # destroying the first window gave a HIDDEN
    before = len(lines(host, "hidden"))
    host.send(VISIBLE, b=0)
    sign(host, "size")
    assert len(lines(host, "hidden")) == before + 1
    assert lines(host, "size") == ["size 480x360 surface 480x360"]


@pytest.mark.parametrize("drawn_while_hidden", [True, False], ids=["new", "old"])
def test_last_frame_is_sent_when_shown_again(player, drawn_while_hidden):
    host = ready(player("mouse"))
    sign(host, "draw red")
    (first,) = host.frames()
    host.send(RELEASE, first)
    host.send(VISIBLE, b=0)
    sign(host, "nothing")
    if drawn_while_hidden:
        sign(host, "draw green")
        sign(host, "draw blue")
    assert host.frames() == []
    host.send(VISIBLE, b=1)
    sign(host, "nothing")
    (again,) = host.frames()
    assert host.colour(again) == (BLUE if drawn_while_hidden else RED)


def test_the_old_picture_waits_for_its_buffer(player):
    host = ready(player("mouse"))
    sign(host, "draw red")
    (first,) = host.frames()
    host.send(VISIBLE, b=0)
    host.send(VISIBLE, b=1)
    sign(host, "nothing")
    assert host.frames() == []
    host.send(RELEASE, first)
    sign(host, "nothing")
    (again,) = host.frames()
    assert host.colour(again) == RED


def test_a_picture_waiting_for_a_buffer_is_not_sent_while_hidden(player):
    host = ready(player("mouse"))
    sign(host, "draw red")
    sign(host, "draw green")
    sign(host, "draw blue")  # both buffers are the host's
    held = host.frames()
    assert len(held) == 2
    host.send(VISIBLE, b=0)
    for buffer in held:
        host.send(RELEASE, buffer)
    sign(host, "nothing")
    sign(host, "nothing")
    assert host.frames() == []
    host.send(VISIBLE, b=1)
    sign(host, "nothing")
    (last,) = host.frames()
    assert host.colour(last) == BLUE


def test_a_window_made_while_hidden_sends_nothing_until_shown(player):
    host = ready(player("mouse-without-window"))
    host.send(VISIBLE, b=0)
    sign(host, "nothing")
    sign(host, "small window")
    sign(host, "draw green")
    sign(host, "nothing")
    assert host.frames() == []
    host.send(VISIBLE, b=1)
    sign(host, "nothing")
    (frame,) = host.frames()
    assert host.colour(frame) == GREEN


@pytest.mark.parametrize("gone", [False, True], ids=["hidden", "hidden-and-gone"])
def test_a_hidden_program_draws_slowly(player, gone):
    host = ready(player("mouse"))
    host.send(VISIBLE, b=0)
    sign(host, "nothing")
    if gone:
        host.disappear()
        sign(host, "nothing")
    began = time.monotonic()
    for _ in range(10):
        sign(host, "draw red")
        if not gone:
            # Or the program would wait for a buffer, hidden or not.
            for buffer in host.frames():
                host.send(RELEASE, buffer)
    # Ten pictures at no more than 15 a second.
    assert time.monotonic() - began > 0.65


def test_a_message_ends_the_wait_of_a_hidden_program(player):
    host = ready(player("mouse"))
    # Both buffers stay the host's, so that only a hidden program can be woken
    # by a message.
    sign(host, "draw red")
    sign(host, "draw red")
    host.send(VISIBLE, b=0)
    sign(host, "nothing")
    number = len(list(host.home.glob("sign-*")))
    (host.home / "next-sign").write_text("time draws\n")
    (host.home / "next-sign").rename(host.home / f"sign-{number}")
    for n in range(1, 6):
        until(host, "a drawing", lambda: len(lines(host, "drawing")) >= n)
        host.send(KEY, BACK, n % 2)
    until(host, "the times", lambda: len(lines(host, "took")) == 5)
    # The least, so that a busy computer does not matter. Without the message
    # each takes 100 ms.
    assert min(int(line.split()[1]) for line in lines(host, "took")) < 60
