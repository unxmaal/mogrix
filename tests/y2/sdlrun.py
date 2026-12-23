"""Watching a program that runs under HostSim."""

from __future__ import annotations

import os
import socket
import struct
import subprocess
import time

LIMIT = 10.0

# Message types of the host protocol.
HELLO, FRAME = 1, 2
WELCOME, RELEASE, KEY, WHEEL, CLOSE, VISIBLE = range(101, 107)
_MESSAGE = struct.Struct("<HHi")
_BUFFER = 480 * 360 * 4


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


class Player:
    """The player, for a test that says itself what is sent and when: nothing
    is answered or released unless the test does it. It can be watched with
    `until`, `sign` and `finish`."""

    def __init__(self, argv, home, env):
        home.mkdir(parents=True, exist_ok=True)
        self.home = home
        self.log_path = home / "app.log"
        self._socket, theirs = socket.socketpair(
            socket.AF_UNIX, socket.SOCK_SEQPACKET
        )
        self._memory = os.memfd_create("test-fb")
        os.ftruncate(self._memory, 2 * _BUFFER)
        with theirs, self.log_path.open("wb") as output:
            self._process = subprocess.Popen(
                argv,
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=output,
                pass_fds=(theirs.fileno(), self._memory),
                env={
                    "PATH": "/usr/bin:/bin",
                    "HOME": str(home),
                    "SDL_VIDEODRIVER": "mogrix",
                    "LD_LIBRARY_PATH": f"{env['MOGRIX_APP_DIR']}/lib",
                    "MOGRIX_HOST_FD": str(theirs.fileno()),
                    "MOGRIX_FB_FD": str(self._memory),
                }
                | env,
            )
        self._socket.settimeout(LIMIT)
        assert _MESSAGE.unpack(self._socket.recv(16)) == (HELLO, 1, 0)
        self.send(WELCOME, 1)
        # With a timeout, even a recv that is told not to wait would.
        self._socket.settimeout(0)

    @property
    def returncode(self):
        return self._process.poll()

    def send(self, kind, a=0, b=0):
        self._socket.send(_MESSAGE.pack(kind, a, b))

    def frames(self):
        """The buffers of the frames that have arrived since the last call."""
        buffers = []
        while True:
            try:
                data = self._socket.recv(16)
            except BlockingIOError:
                return buffers
            if not data:
                return buffers
            kind, a, _ = _MESSAGE.unpack(data)
            assert kind == FRAME
            buffers.append(a)

    def colour(self, buffer):
        """The colour of a buffer's first pixel."""
        return tuple(os.pread(self._memory, 3, buffer * _BUFFER))

    def disappear(self):
        self._socket.close()

    def stop_reading(self):
        """A send by the program now fails, though it sees no end of file."""
        self._socket.shutdown(socket.SHUT_RD)

    def close(self):
        """The exit code of the program, which has LIMIT seconds to end."""
        return self._process.wait(LIMIT)

    def kill(self):
        self._process.kill()
        self._process.wait()
        self._socket.close()
        os.close(self._memory)
