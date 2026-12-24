"""Rockbox's Metronome as an app with sound, run by HostSim.

Build the app and the installer first:
    uv run mogrix y2 build rockbox_metronome --target host
    cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml

What it plays is read as the player reads it, at the speed of playback. A click
is found at its first loud sample, so tempo is measured in samples; the time
each was read shows that the sound keeps up with the clock.
"""

from __future__ import annotations

import os
import statistics
import subprocess
import sys
import time
from array import array
from contextlib import contextmanager

from mogrix.y2 import recipe as recipes
from mogrix.y2.hostsim import BACK, NEXT, PLAY_PAUSE, SELECT, HostSim
from tests.y2.puzhelpers import same, turn, wait_for, wait_picture
from tests.y2.rbxhelpers import (
    built,
    bundle_installs_and_starts,
    close,
    draws_nothing,
    in_menu,
    quick,
    sleeps,
    wait_menu,
    wakeups,
)

SHOTS = recipes.WORK / "shots" / "A16"
RATE = 44100
# A click's first sample is half of full scale.
LOUD = 8000
GOLD, WHITE = (255, 208, 96), (255, 255, 255)


def launch(home) -> HostSim:
    one = built("metronome")
    prefix = recipes.prefix_dir("host")
    return HostSim(
        [prefix / one.app.exec],
        home,
        env={"MOGRIX_APP_DIR": str(prefix)},
        sound=True,
    )


def settings(home) -> dict:
    lines = (home / "metronome.cfg").read_text().splitlines()
    return {
        name: int(value)
        for name, value in (line.split(": ") for line in lines)
    }


def shot(sim, name, frame=None):
    SHOTS.mkdir(parents=True, exist_ok=True)
    sim.save_png(SHOTS / f"{name}.png", frame)


# ---- the sound ----


def heard(sim, since):
    """The left channel of what was read from `since` on, and for each chunk
    the number of its first sample with the time it was read."""
    left, reads = array("h"), []
    for at, data in sim.played():
        if at >= since:
            both = array("h", data)
            assert both[::2] == both[1::2], "left and right differ"
            reads.append((len(left), at))
            left.extend(both[::2])
    return left, reads


def onsets(left):
    """The first loud sample of each click."""
    found, last = [], -RATE
    for at, value in enumerate(left):
        if abs(value) > LOUD:
            if at - last > 4000:
                found.append(at)
            last = at
    return found


def clicks(sim, since, count, bpm):
    """Wait for `count` whole clicks, and give the samples and their onsets."""
    end = time.monotonic() + count * 60 / bpm + 8
    time.sleep(max(0, since + (count - 1) * 60 / bpm - time.monotonic()))
    while True:
        left, reads = heard(sim, since)
        found = onsets(left)
        # The one after the last wanted shows that the last is whole.
        if len(found) > count:
            return left, found[:count], reads
        assert time.monotonic() < end, f"only {len(found)} of {count} clicks"
        time.sleep(0.1)


def evenly(found, bpm):
    """Every click is within one sample of where the tempo puts it."""
    period = 60 * RATE / bpm
    gaps = [b - a for a, b in zip(found, found[1:])]
    assert all(abs(gap - period) <= 1 for gap in gaps), (period, gaps)
    # And no error adds up.
    off = [at - found[0] - n * period for n, at in enumerate(found)]
    assert all(abs(value) <= 1 for value in off), (period, off)


def keeps_up(found, reads):
    """No pause that the joined samples would hide: each click was read as long
    after the first as its place says. The first read takes a little ahead."""
    late = []
    for onset in found[1:]:
        at = next(t for first, t in reversed(reads) if first <= onset)
        late.append(at - onset / RATE)
    assert max(late) - min(late) < 0.3, late
    drift = statistics.median(late[-4:]) - statistics.median(late[:4])
    assert abs(drift) < 0.12, late


def accents(left, found):
    """For each click, whether it has the sound of the first of all, which is
    the first beat of a bar. There are two sounds."""
    sounds = [left[at : at + 1000].tobytes() for at in found]
    assert len(set(sounds)) == 2, f"{len(set(sounds))} click sounds"
    return [sound == sounds[0] for sound in sounds]


def bars(beats, count):
    return [n % beats == 0 for n in range(count)]


def silent(sim):
    """Nothing more is written: what was in the pipe has gone."""
    time.sleep(0.3)
    before = len(sim.played())
    time.sleep(0.6)  # longer than a beat at any tempo used here
    after = sim.played()
    assert len(after) == before, f"{len(after) - before} more chunks of sound"


def starts(sim, key=SELECT):
    """Press the key; the clicks begin at once, with a first beat."""
    since = time.monotonic()
    sim.tap(key)
    at, _ = sim.wait_sound(2, since=since)
    assert at - since < 0.5, "the sound began late"
    return since


@contextmanager
def load():
    """A busy process for every processor."""
    busy = []
    try:
        for _ in range(os.cpu_count()):
            busy.append(
                subprocess.Popen([sys.executable, "-I", "-S", "-c",
                                  "while True: pass"])
            )
        yield
    finally:
        for process in busy:
            process.kill()
        for process in busy:
            process.wait()


# ---- the screen ----


def pixel(frame, x, y):
    start = (y * 480 + x) * 4
    return tuple(frame[start : start + 3])


def lit(frame, beats=4):
    """The number of the beat that is shown, from 0, or None."""
    step = min(56, (480 - 40) // beats)
    size = step * 5 // 8
    found = []
    for n in range(beats):
        x = (480 - step * beats) // 2 + n * step + (step - size) // 2
        colour = pixel(frame, x + size // 2, 236 + size // 2)
        for wanted in (GOLD, WHITE):
            if all(abs(a - b) < 10 for a, b in zip(colour, wanted)):
                # Gold is the first beat's alone.
                assert (wanted == GOLD) == (n == 0), (n, colour)
                found.append(n)
    assert len(found) <= 1, found
    return found[0] if found else None


def beats_shown(sim, count, beats=4):
    """The next `count` beats shown, with their pictures."""
    shown, pictures, last = [], {}, None
    end = time.monotonic() + count + 3
    while len(shown) < count:
        assert time.monotonic() < end, f"only the beats {shown} are shown"
        frame = sim.wait_frame(3)
        now = lit(frame, beats)
        if now is not None and now != last:
            shown.append(now)
            pictures[now] = frame
        last = now
    assert all(b == (a + 1) % beats for a, b in zip(shown, shown[1:])), shown
    return pictures


def wheel(sim, clicks_):
    """Turn slowly: a quick spin takes bigger steps."""
    for _ in range(abs(clicks_)):
        turn(sim, 1 if clicks_ > 0 else -1)
        time.sleep(0.07)  # over the 50 ms of a quick spin


def open_menu(sim):
    quick(sim, BACK)
    return wait_menu(sim)


def choose_beats(sim, now, beats):
    """From the main screen, through the menu, to another number of beats."""
    open_menu(sim)
    turn(sim, 1)  # Beats in a Bar
    top = sim.latest_frame()
    sim.tap(SELECT)
    wait_for(sim, "list of numbers", lambda f: not same(f, top))
    sim.wait_stable(quiet=0.3, timeout=5)
    turn(sim, beats - now)
    sim.tap(SELECT)
    wait_for(sim, "main screen", lambda f: not in_menu(f))
    return sim.wait_stable(quiet=0.3, timeout=5)


def open_taps(sim):
    open_menu(sim)
    sim.tap(SELECT)  # Tap the Tempo
    wait_for(sim, "screen for tapping", lambda f: not in_menu(f))
    return sim.wait_stable(quiet=0.3, timeout=5)


# ---- the tests ----


def test_the_clicks_are_evenly_spaced(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        wait_picture(sim)
        since = starts(sim)
        left, found, reads = clicks(sim, since, 13, 120)
        assert found[0] == 0, "the first click comes late"
        evenly(found, 120)
        keeps_up(found, reads)
        assert accents(left, found) == bars(4, 13)
        print("at 120:", sorted({b - a for a, b in zip(found, found[1:])}))
        sim.tap(SELECT)
        silent(sim)

        wheel(sim, 17)  # to 137, which is no whole number of samples
        since = starts(sim)
        # This time every processor is busy with something else as well.
        with load():
            left, found, reads = clicks(sim, since, 13, 137)
        evenly(found, 137)
        keeps_up(found, reads)
        assert accents(left, found) == bars(4, 13)
        print("at 137:", sorted({b - a for a, b in zip(found, found[1:])}))
        close(sim, "running")
    assert settings(home) == {"bpm": 137, "beats": 4}


def test_the_beats_in_a_bar(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        wait_picture(sim)
        since = starts(sim)
        pictures = beats_shown(sim, 5)
        left, found, _ = clicks(sim, since, 5, 120)
        assert accents(left, found) == bars(4, 5)
        shot(sim, "running-first-beat", pictures[0])
        shot(sim, "running-other-beat", pictures[2])

        choose_beats(sim, 4, 3)  # the menu stops it
        silent(sim)
        since = starts(sim)
        left, found, _ = clicks(sim, since, 4, 120)
        evenly(found, 120)
        assert accents(left, found) == bars(3, 4)
        beats_shown(sim, 4, beats=3)
        close(sim, "running")
    assert settings(home) == {"bpm": 120, "beats": 3}

    with launch(home) as sim:
        wait_picture(sim)
        since = starts(sim)
        left, found, _ = clicks(sim, since, 4, 120)
        assert accents(left, found) == bars(3, 4)
        stopped = choose_beats(sim, 3, 12)
        shot(sim, "stopped-12-beats", stopped)
        since = starts(sim)
        shot(sim, "running-12-beats", beats_shown(sim, 3, beats=12)[0])
        close(sim, "running")
    assert settings(home) == {"bpm": 120, "beats": 12}


def test_select_and_play_start_and_stop(tmp_path):
    with launch(tmp_path / "home") as sim:
        stopped = wait_picture(sim)
        shot(sim, "stopped", stopped)
        silent(sim)
        for start, stop in [
            (PLAY_PAUSE, PLAY_PAUSE),
            (SELECT, PLAY_PAUSE),
            (PLAY_PAUSE, SELECT),
        ]:
            since = starts(sim, start)
            left, found, _ = clicks(sim, since, 3, 120)
            # Nothing is left over from the run before.
            assert found[0] == 0
            evenly(found, 120)
            assert accents(left, found[:2]) == [True, False]
            wait_for(sim, "running picture", lambda f: lit(f) is not None)
            sim.tap(stop)
            wait_for(sim, "stopped picture", lambda f: same(f, stopped))
            silent(sim)
            draws_nothing(sim, 0.4)


def test_the_wheel_sets_the_tempo_and_it_is_kept(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        at_120 = wait_picture(sim)
        wheel(sim, 1)
        assert not same(sim.latest_frame(), at_120)
        wheel(sim, -1)
        assert same(sim.latest_frame(), at_120)
        wheel(sim, 20)
        chosen = sim.wait_stable(quiet=0.3, timeout=5)
        # Not hidden before this, so CLOSE alone saves.
        close(sim, "stopped")
    assert settings(home) == {"bpm": 140, "beats": 4}

    with launch(home) as sim:
        assert same(wait_picture(sim), chosen)
        since = starts(sim)
        _, found, _ = clicks(sim, since, 3, 140)
        evenly(found, 140)
        # Turned while running, it takes the new tempo and goes on.
        for _ in range(10):
            sim.wheel(1)
            time.sleep(0.07)
        time.sleep(1.0)
        _, found, _ = clicks(sim, since, 10, 145)
        evenly(found[-4:], 150)
        close(sim, "running")
    assert settings(home) == {"bpm": 150, "beats": 4}


def test_tapping_sets_the_tempo(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        wait_picture(sim)
        wheel(sim, 10)  # away from 120, so that tapping has to set it
        first = open_taps(sim)
        shot(sim, "tapping", first)
        began = time.monotonic() + 0.2
        for n in range(7):
            time.sleep(max(0, began + 0.5 * n - time.monotonic()))
            quick(sim)
        later = sim.wait_stable(quiet=0.3, timeout=5)
        assert not same(later, first)
        shot(sim, "tapping-done", later)
        silent(sim)
        quick(sim, BACK)
        wait_for(sim, "main screen", lambda f: not same(f, later))
        sim.wait_stable(quiet=0.3, timeout=5)
        close(sim, "stopped")
    tapped = settings(home)["bpm"]
    print("tapped:", tapped)
    assert 116 <= tapped <= 124


def test_it_goes_on_while_hidden_and_draws_nothing(tmp_path, monkeypatch):
    # Read nothing ahead after a silence, so that every gap, however short,
    # stays in the times of what follows.
    monkeypatch.setattr("mogrix.y2.hostsim._SOUND_SLACK", 0.0)
    home = tmp_path / "home"
    home.mkdir()
    # Fast: an app that waits for the screen it cannot see, 100 ms a picture,
    # then falls behind within a few seconds.
    (home / "metronome.cfg").write_text("bpm: 300\nbeats: 4\n")
    with launch(home) as sim:
        stopped = wait_picture(sim)
        sim.visible(False)
        draws_nothing(sim)
        silent(sim)
        sim.visible(True)
        assert same(sim.wait_stable(quiet=0.3, timeout=5), stopped)

        since = starts(sim)
        pictures = beats_shown(sim, 5)
        sim.visible(False)
        time.sleep(0.3)
        before = wakeups(sim)
        draws_nothing(sim, 5.0)
        print("wakeups a second, hidden:", (wakeups(sim) - before) / 5.0)
        sim.visible(True)
        # The player's SDL sends the old picture again first, then the new one.
        time.sleep(0.15)
        frame = sim.latest_frame()
        assert same(frame, pictures[lit(frame)])
        for now, frame in beats_shown(sim, 5).items():
            assert same(frame, pictures[now]), f"beat {now} looks different"
        left, found, reads = clicks(sim, since, 50, 300)
        evenly(found, 300)
        keeps_up(found, reads)
        assert accents(left, found) == bars(4, 50)
        close(sim, "running")


def test_quiet_stops_the_sound(tmp_path):
    with launch(tmp_path / "home") as sim:
        stopped = wait_picture(sim)
        for hidden in (False, True):
            since = starts(sim)
            clicks(sim, since, 2, 120)
            if hidden:
                sim.visible(False)
            sim.quiet()
            if hidden:
                time.sleep(0.3)
                sim.visible(True)
            wait_for(sim, "stopped picture", lambda f: same(f, stopped))
            # The player throws sound away until a key. Next is one that the
            # app does not use: after it, anything still written is heard.
            sim.tap(NEXT)
            silent(sim)
            before = wakeups(sim)
            draws_nothing(sim, 0.5)
            assert wakeups(sim) - before <= 1, "it wakes after QUIET"

        since = starts(sim)  # one press of Select
        _, found, _ = clicks(sim, since, 3, 120)
        evenly(found, 120)


def test_it_sleeps_when_stopped(tmp_path):
    with launch(tmp_path / "home") as sim:
        wait_picture(sim)
        sleeps(sim, "the first screen")
        since = starts(sim)
        clicks(sim, since, 2, 120)
        # The count does see the app when it is awake.
        before = wakeups(sim)
        time.sleep(2.0)
        running = (wakeups(sim) - before) / 2.0
        print("wakeups a second, running:", running)
        assert 5 < running < 100
        sim.tap(SELECT)
        sleeps(sim, "stopped by Select")
        starts(sim)  # and the menu stops it
        open_menu(sim)
        sleeps(sim, "the menu")
        quick(sim, BACK)
        wait_for(sim, "main screen", lambda f: not in_menu(f))
        open_taps(sim)
        sleeps(sim, "the screen for tapping")


def test_close_is_answered_in_every_state(tmp_path):
    def stall(sim):
        """The player reads no more, so the pipe stays full."""
        starts(sim)
        with sim._changed:
            sim._due = time.monotonic() + 3600
        silent(sim)
        before = wakeups(sim)
        time.sleep(1.0)
        assert wakeups(sim) - before < 60, "a full pipe keeps it busy"

    def hidden(sim):
        starts(sim)
        sim.visible(False)
        time.sleep(0.5)

    def quieted(sim):
        starts(sim)
        sim.quiet()
        time.sleep(0.3)

    def beats_list(sim):
        open_menu(sim)
        turn(sim, 1)
        sim.tap(SELECT)
        time.sleep(0.3)

    def running(sim):
        clicks(sim, starts(sim), 2, 121)

    states = {
        "stopped": lambda sim: None,
        "running": running,
        "full pipe": stall,
        "hidden": hidden,
        "quiet": quieted,
        "menu": open_menu,
        "beats list": beats_list,
        "tapping": open_taps,
    }
    for where, reach in states.items():
        home = tmp_path / where
        with launch(home) as sim:
            wait_picture(sim)
            wheel(sim, 1)
            reach(sim)
            if where == "menu":
                shot(sim, "menu")
            if where == "beats list":
                shot(sim, "beats-list")
            close(sim, where)
        assert settings(home) == {"bpm": 121, "beats": 4}, where


def test_the_bundle_asks_for_sound_and_starts(tmp_path, monkeypatch):
    bundle_installs_and_starts(
        tmp_path, monkeypatch, "metronome", "Metronome", wait_picture
    )
    app = tmp_path / "apps" / "rockbox-metronome" / "current"
    manifest = (app / "app.json").read_text().replace(" ", "")
    assert '"sound":true' in manifest
    with HostSim(
        [app / "bin/rockbox-metronome"], tmp_path / "home", sound=True
    ) as sim:
        wait_picture(sim)
        _, found, _ = clicks(sim, starts(sim), 3, 120)
        evenly(found, 120)
        close(sim, "installed")
