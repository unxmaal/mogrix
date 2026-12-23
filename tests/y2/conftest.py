"""Fixtures for the programs that are built against our SDL2.

Build SDL2 first: uv run mogrix y2 build sdl2 --target host
"""

from __future__ import annotations

import os
import shlex
import socket
import subprocess
from pathlib import Path

import pytest

from mogrix.y2.hostsim import HostSim
from mogrix.y2.recipe import prefix_dir
from tests.y2.sdlrun import Player

SDLAPP_SOURCE = Path(__file__).with_name("sdlapp.c")


@pytest.fixture(scope="session")
def sdl_prefix():
    prefix = prefix_dir("host")
    if not (prefix / "lib/pkgconfig/sdl2.pc").is_file():
        pytest.fail(
            f"SDL2 is not built in {prefix}: run "
            "`uv run mogrix y2 build sdl2 --target host`",
            pytrace=False,
        )
    return prefix


@pytest.fixture(scope="session")
def sdlapp(sdl_prefix, tmp_path_factory):
    """The test program, built once. Its first argument is the mode."""
    program = tmp_path_factory.mktemp("sdlapp") / "sdlapp"
    env = os.environ | {"PKG_CONFIG_LIBDIR": str(sdl_prefix / "lib/pkgconfig")}
    env.pop("PKG_CONFIG_PATH", None)

    def run(command):
        done = subprocess.run(command, env=env, capture_output=True, text=True)
        if done.returncode:
            pytest.fail(f"{shlex.join(command)}\n{done.stderr}", pytrace=False)
        return done.stdout

    flags = shlex.split(run(["pkg-config", "--cflags", "--libs", "sdl2"]))
    run(
        ["gcc", "-Wall", "-Wextra", "-Werror", "-O1", "-o", str(program),
         str(SDLAPP_SOURCE), *flags]
    )
    return program


@pytest.fixture
def sdl_env(sdl_prefix):
    """What a program needs to find our SDL2, to add to the environment."""
    return {"MOGRIX_APP_DIR": str(sdl_prefix)}


@pytest.fixture
def start(sdlapp, sdl_env, tmp_path):
    """Start the test program in a mode, under HostSim."""
    running = []

    def start(mode, env=None, **arguments):
        env = sdl_env | (env or {})
        sim = HostSim([sdlapp, mode], tmp_path / "home", env=env, **arguments)
        running.append(sim)
        return sim

    yield start
    for sim in running:
        sim.__exit__(None, None, None)


# Without HostSim, for a test that is the player itself.


@pytest.fixture
def player(sdlapp, sdl_env, tmp_path):
    """Start the test program in a mode, with the test as the player."""
    running = []

    def player(mode):
        made = Player([sdlapp, mode], tmp_path / "player", sdl_env)
        running.append(made)
        return made

    yield player
    for made in running:
        made.kill()


@pytest.fixture
def connection():
    """The player's end and the app's end of the socket."""
    host, app = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    with host, app:
        yield host, app


@pytest.fixture
def memory():
    """Make a memfd for the screen buffers, of the right size unless told."""
    made = []

    def make(size=2 * 480 * 360 * 4):
        number = os.memfd_create("test-fb")
        made.append(number)
        os.ftruncate(number, size)
        return number

    yield make
    for number in made:
        os.close(number)
