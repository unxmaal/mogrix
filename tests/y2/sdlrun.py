"""Watching a program that runs under HostSim."""

from __future__ import annotations

import time

LIMIT = 10.0


def until(sim, what, ready):
    end = time.monotonic() + LIMIT
    while True:
        if ready():
            return
        assert time.monotonic() < end, f"timed out waiting for {what}: {log(sim)}"
        time.sleep(0.01)


def log(sim):
    return sim.log_path.read_text(errors="replace")


def sign(sim, command):
    """Give a program in a mouse mode its next command, and wait until it has
    done it. It first prints whatever was sent to it before this call."""
    number = len(list(sim.home.glob("sign-*")))
    temporary = sim.home / "next-sign"
    temporary.write_text(command + "\n")
    temporary.rename(sim.home / f"sign-{number}")
    until(sim, command, lambda: f"did {number}" in log(sim).splitlines())


def finish(sim):
    """Wait for the program to end by itself and well. Returns what it printed."""
    until(sim, "the program to end", lambda: sim.returncode is not None)
    assert sim.close() == 0, log(sim)
    return log(sim)
