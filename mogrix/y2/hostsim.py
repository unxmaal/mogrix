"""A pretend player: runs an app as the Rust host does, for tests."""

from __future__ import annotations

SELECT = 1
BACK = 2


class ProtocolError(Exception):
    """The app broke the host protocol, and was killed."""


class AppEnded(Exception):
    """The app is over. `returncode` is as in `subprocess`."""

    def __init__(self, returncode: int, message: str):
        super().__init__(message)
        self.returncode = returncode


class HostSim:
    def __init__(self, argv, home, env=None, auto_release=True):
        raise NotImplementedError("HostSim")
