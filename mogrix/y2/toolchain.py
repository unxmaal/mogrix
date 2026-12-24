"""The compilers for each target.

`environment(target)` returns variables for the build steps. A value may
contain `{prefix}`, which the build replaces with the target's prefix. The
build puts its own prefix settings before any PATH, PKG_CONFIG_PATH,
LD_LIBRARY_PATH, CPPFLAGS, LDFLAGS and CMAKE_ARGS given here, and passes
every other variable on unchanged.

`install()` fetches the ARM compiler named in targets/y2/toolchain.yaml and
unpacks it to <WORK>/toolchain. Nothing else downloads it.
"""

from __future__ import annotations

import contextlib
import fcntl
import os
import re
import shutil
import subprocess
import types
from pathlib import Path

import yaml

from mogrix.y2 import recipe

# The PATH every step gets after the prefix and the toolchain's own folders.
SYSTEM_PATH = "/usr/local/bin:/usr/bin:/bin"
# The toolchains that `mogrix y2 toolchain` gets, by name and archive hash.
CONFIG = Path(__file__).resolve().parents[2] / "targets" / "y2" / "toolchain.yaml"
# Written inside an unpacked toolchain once it is complete.
STAMP = ".y2-archive-sha256"
# The flags for the Cortex-A7 and its hard-float NEON, as the Y2 runs them.
ARM_FLAGS = "-mtune=cortex-a7 -mfpu=neon-vfpv4 -mfloat-abi=hard"
# Keeps this computer's folders out of programs, which would otherwise hold
# them in __FILE__. Setting CFLAGS turns off configure's own -O2.
PATH_FLAGS = "-ffile-prefix-map={prefix}=."


class ToolchainError(Exception):
    pass


def _query(compiler: str, flag: str) -> str:
    """What the compiler prints for one query flag, such as -dumpmachine."""
    try:
        done = subprocess.run(
            [compiler, flag],
            env={"PATH": SYSTEM_PATH, "LC_ALL": "C"},
            capture_output=True, text=True, timeout=30, check=True,
        )
    except (OSError, subprocess.SubprocessError) as error:
        raise ToolchainError(f"cannot run {compiler} {flag}: {error}") from None
    answer = done.stdout.strip()
    if not answer:
        raise ToolchainError(f"{compiler} {flag} printed nothing")
    return answer


def _triplet(compiler: str) -> str:
    return _query(compiler, "-dumpmachine")


def _root() -> Path:
    """Where the ARM compiler is unpacked. Read each time, so tests can move it."""
    return recipe.WORK / "toolchain"


def _config() -> dict:
    """The name, url and sha256 of the ARM toolchain, all checked."""
    try:
        data = yaml.safe_load(CONFIG.read_bytes())
    except (OSError, yaml.YAMLError) as error:
        raise ToolchainError(
            f"cannot read {CONFIG}: {' '.join(str(error).split())}"
        ) from None
    if not isinstance(data, dict) or set(data) != {"name", "url", "sha256"}:
        raise ToolchainError(f"{CONFIG} needs exactly the fields name, url and sha256")
    for field in ("name", "url", "sha256"):
        if not isinstance(data[field], str) or not data[field].strip():
            raise ToolchainError(f"'{field}' in {CONFIG} must be non-empty text")
    if not re.fullmatch(r"[0-9a-f]{64}", data["sha256"]):
        raise ToolchainError(f"'sha256' in {CONFIG} must be 64 lower-case hex digits")
    return data


def _stamp(root: Path) -> str | None:
    try:
        return (root / STAMP).read_text().strip()
    except FileNotFoundError:
        return None


@contextlib.contextmanager
def _lock(path: Path, say):
    with open(path, "w") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            say(f"waiting for another toolchain install ({path}) ...")
            fcntl.flock(handle, fcntl.LOCK_EX)
        yield


def install(say=print) -> Path:
    """Fetch, check and unpack the ARM toolchain. Return its folder."""
    from mogrix.y2 import build  # build imports this module, so not at the top

    config = _config()
    root = _root()
    root.parent.mkdir(parents=True, exist_ok=True)
    with _lock(root.with_name(root.name + ".lock"), say):
        if _stamp(root) == config["sha256"]:
            say(f"the ARM toolchain is already installed in {root}")
            return root
        # _fetch wants a recipe: these are all it reads of one.
        source = types.SimpleNamespace(
            archive=recipe.WORK / "dl" / config["sha256"],
            private=False,
            source=config["url"],
            sha256=config["sha256"],
        )
        say(f"fetching {config['name']} from {config['url']}")
        archive = build._fetch(source)
        # Unpack beside the old one, stamp it, and only then swap it in, so a
        # stopped run leaves nothing that looks like a whole compiler.
        staging = root.with_name(root.name + ".unpacking")
        shutil.rmtree(staging, ignore_errors=True)
        build._unpack(archive, staging)
        (staging / STAMP).write_text(config["sha256"] + "\n")
        old = root.with_name(root.name + ".old")
        shutil.rmtree(old, ignore_errors=True)
        if root.exists():
            os.rename(root, old)
        os.rename(staging, root)
        shutil.rmtree(old, ignore_errors=True)
    say(f"unpacked {config['name']} to {root}")
    return root


def environment(target: str) -> dict[str, str]:
    if target == "host":
        return {
            "CC": "gcc", "CXX": "g++", "HOST": _triplet("gcc"),
            "CFLAGS": PATH_FLAGS, "CXXFLAGS": PATH_FLAGS,
        }
    if target == "arm":
        root = _root()
        bin_dir = root / "bin"
        cc = bin_dir / "arm-linux-gcc"
        if not cc.is_file():
            raise ToolchainError(
                f"the ARM compiler is not installed in {root}; "
                "run `uv run mogrix y2 toolchain`"
            )
        sha256 = _config()["sha256"]
        if _stamp(root) != sha256:
            raise ToolchainError(
                f"the ARM compiler in {root} is not the one {CONFIG} names; "
                "run `uv run mogrix y2 toolchain`"
            )
        cxx = bin_dir / "arm-linux-g++"
        # The sysroot's own libraries (libm, libdl) are found only if it is on
        # CMake's find root: MODE_LIBRARY=ONLY searches nothing else.
        triplet = _triplet(str(cc))
        sysroot = root / triplet / "sysroot"
        return {
            "CC": str(cc),
            "CXX": str(cxx),
            "HOST": triplet,
            # Not used by any step: it makes a new compiler rebuild everything.
            "TOOLCHAIN_SHA256": sha256,
            "CFLAGS": f"{ARM_FLAGS} {PATH_FLAGS}",
            "CXXFLAGS": f"{ARM_FLAGS} {PATH_FLAGS}",
            "LDFLAGS": "-static-libgcc -static-libstdc++",
            "AR": str(bin_dir / "arm-linux-ar"),
            "RANLIB": str(bin_dir / "arm-linux-ranlib"),
            "STRIP": str(bin_dir / "arm-linux-strip"),
            "NM": str(bin_dir / "arm-linux-nm"),
            "OBJCOPY": str(bin_dir / "arm-linux-objcopy"),
            "READELF": str(bin_dir / "arm-linux-readelf"),
            "PKG_CONFIG_LIBDIR": "{prefix}/lib/pkgconfig:{prefix}/share/pkgconfig",
            "CMAKE_ARGS": " ".join([
                "-DCMAKE_SYSTEM_NAME=Linux",
                "-DCMAKE_SYSTEM_PROCESSOR=armv7l",
                f"-DCMAKE_C_COMPILER={cc}",
                f"-DCMAKE_CXX_COMPILER={cxx}",
                "-DCMAKE_FIND_ROOT_PATH={prefix};" + str(sysroot),
                "-DCMAKE_FIND_ROOT_PATH_MODE_LIBRARY=ONLY",
                "-DCMAKE_FIND_ROOT_PATH_MODE_INCLUDE=ONLY",
                "-DCMAKE_FIND_ROOT_PATH_MODE_PACKAGE=ONLY",
                "-DCMAKE_FIND_ROOT_PATH_MODE_PROGRAM=NEVER",
            ]),
        }
    raise ToolchainError(f"unknown target '{target}' (known: host, arm)")
