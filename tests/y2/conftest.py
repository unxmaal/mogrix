"""Fixtures for the programs that are built against our SDL2.

Build SDL2 first: uv run mogrix y2 build sdl2 --target host
"""

from __future__ import annotations

import os
import shlex
import subprocess
from pathlib import Path

import pytest

from mogrix.y2.recipe import prefix_dir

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
