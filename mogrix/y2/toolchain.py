"""The compilers for each target.

`environment(target)` returns variables for the build steps. A value may
contain `{prefix}`, which the build replaces with the target's prefix. The
build puts its own prefix settings before any PATH, PKG_CONFIG_PATH,
LD_LIBRARY_PATH, CPPFLAGS, LDFLAGS and CMAKE_ARGS given here, and passes
every other variable on unchanged.
"""

from __future__ import annotations

import subprocess
from pathlib import Path

# The PATH every step gets after the prefix and the toolchain's own folders.
SYSTEM_PATH = "/usr/local/bin:/usr/bin:/bin"


# The toolchains that `mogrix y2 toolchain` gets, by name and archive hash.
CONFIG = Path(__file__).resolve().parents[2] / "targets" / "y2" / "toolchain.yaml"


class ToolchainError(Exception):
    pass


def install(say=print) -> Path:
    raise NotImplementedError("mogrix y2 toolchain")


def _triplet(compiler: str) -> str:
    try:
        done = subprocess.run(
            [compiler, "-dumpmachine"],
            env={"PATH": SYSTEM_PATH, "LC_ALL": "C"},
            capture_output=True, text=True, timeout=30, check=True,
        )
    except (OSError, subprocess.SubprocessError) as error:
        raise ToolchainError(f"cannot run {compiler} -dumpmachine: {error}") from None
    triplet = done.stdout.strip()
    if not triplet:
        raise ToolchainError(f"{compiler} -dumpmachine printed nothing")
    return triplet


def environment(target: str) -> dict[str, str]:
    if target == "host":
        return {"CC": "gcc", "CXX": "g++", "HOST": _triplet("gcc")}
    if target == "arm":
        raise NotImplementedError("the arm toolchain")
    raise ToolchainError(f"unknown target '{target}' (known: host)")
